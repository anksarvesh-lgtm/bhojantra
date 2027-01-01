//! Adaptive Liquid Glass shell:
//! - Desktop / wide tablet (>= 860px): 258px grouped left navigation rail + outlet switcher + IST clock.
//! - Compact tablet / phone (< 860px): slim header + horizontal scrollable nav strip.

use crate::theme::{Palette, BREAKPOINT_RAIL_COLLAPSE, R_MD, R_SM};
use crate::widgets::{brand_mark, nav_icon, pill, PillTone};
use egui::{Align, CornerRadius, Frame, Margin, RichText, ScrollArea, Stroke, Ui};
use bhojantra_core::app_suite::AppProfile;
use bhojantra_core::founder::{FounderGroup, FounderTool};
use bhojantra_core::{AppState, NavGroup, NavSection, Role, ThemeMode};

pub fn using_founder_sidebar(state: &AppState) -> bool {
    state.app_profile == AppProfile::FounderAdminMobile
        || (state.active_role.is_global_access() && state.founder_hub.show_founder_sidebar)
}

pub fn render_left_rail(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let visible: Vec<NavSection> = NavSection::ALL
        .into_iter()
        .filter(|s| state.is_nav_visible(*s))
        .collect();

    egui::Panel::left("pos_nav_rail")
        .exact_size(258.0)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(p.glass_solid)
                .stroke(Stroke::new(1.0, p.line))
                .inner_margin(Margin::symmetric(14, 14)),
        )
        .show(ui, |ui| {
            // Brand header
            ui.horizontal(|ui| {
                brand_mark(ui, 40.0, p);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(&state.settings.app_name).font(crate::theme::bold_font(15.5)).color(p.brand_primary));
                    ui.label(RichText::new(bhojantra_core::brand::APP_DISPLAY_BRAND).size(12.2).color(p.muted));
                });
            });

            ui.add_space(10.0);

            // Outlet + Role switcher
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.label(RichText::new("OUTLET").font(crate::theme::bold_font(11.0)).color(p.muted));
                    let active_outlet_lbl = if state.selected_outlet_id == "all" {
                        "All Outlets".to_owned()
                    } else {
                        state.active_outlet().map(|o| format!("{} · {}", o.code, o.city)).unwrap_or_else(|| "Select".into())
                    };
                    egui::ComboBox::from_id_salt("rail_outlet_picker")
                        .width(ui.available_width())
                        .selected_text(RichText::new(active_outlet_lbl).size(12.0).color(p.ink).strong())
                        .show_ui(ui, |ui| {
                            if state.active_role.is_global_access()
                                && ui.selectable_label(state.selected_outlet_id == "all", "All Outlets (Global)").clicked()
                            {
                                state.select_outlet("all".into());
                            }
                            let outlets_list: Vec<(String, String)> = state
                                .outlets
                                .iter()
                                .map(|o| (o.id.clone(), format!("{} · {}", o.code, o.name)))
                                .collect();
                            for (oid, lbl) in outlets_list {
                                if ui.selectable_label(state.selected_outlet_id == oid, lbl).clicked() {
                                    state.select_outlet(oid);
                                }
                            }
                        });
                    ui.add_space(4.0);
                    ui.label(RichText::new("WORKSPACE ROLE").font(crate::theme::bold_font(11.0)).color(p.muted));
                    egui::ComboBox::from_id_salt("rail_role_picker")
                        .width(ui.available_width())
                        .selected_text(RichText::new(state.active_role.label()).size(12.0).color(p.ink).strong())
                        .show_ui(ui, |ui| {
                            for role in Role::ALL {
                                if ui.selectable_label(state.active_role == role, role.label()).clicked() {
                                    state.switch_role(role);
                                }
                            }
                        });
                });

            ui.add_space(6.0);
            if state.active_role.is_global_access() && state.app_profile != AppProfile::FounderAdminMobile {
                ui.horizontal(|ui| {
                    let f_on = state.founder_hub.show_founder_sidebar;
                    if crate::widgets::chip_tab(ui, "Founder (27)", f_on, p).clicked() {
                        state.founder_hub.show_founder_sidebar = true;
                    }
                    if crate::widgets::chip_tab(ui, "POS Suite", !f_on, p).clicked() {
                        state.founder_hub.show_founder_sidebar = false;
                    }
                });
            }

            ui.add_space(6.0);
            let footer_reserve = 66.0;
            let nav_max_h = (ui.available_height() - footer_reserve).max(120.0);

            ScrollArea::vertical()
                .id_salt("rail_scroll")
                .max_height(nav_max_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.5;
                    if using_founder_sidebar(state) {
                        for grp in FounderGroup::ALL {
                            let mut grp_tools: Vec<FounderTool> = FounderTool::ALL
                                .into_iter()
                                .filter(|t| t.group() == grp && state.founder_hub.is_founder_tool_enabled(*t))
                                .collect();
                            grp_tools.sort_by_key(|t| t.label().to_ascii_lowercase());
                            if grp_tools.is_empty() { continue; }
                            ui.add_space(7.0);
                            ui.label(RichText::new(grp.label()).font(crate::theme::bold_font(11.2)).color(p.muted));
                            for tool in grp_tools {
                                let active = state.founder_hub.active_tool == tool;
                                let row_id = ui.scope_id().with(("ft_rail", tool));
                                let reduced = crate::motion::is_reduced_motion(ui.ctx());
                                let active_t = crate::motion::animate_spring(ui.ctx(), row_id.with("act"), if active { 1.0 } else { 0.0 }, 0.2, 1.0, reduced);
                                let fill = crate::motion::lerp_color(egui::Color32::TRANSPARENT, p.coral.gamma_multiply(0.18), active_t);
                                let stroke = if active_t > 0.05 { Stroke::new(1.0, p.coral.gamma_multiply(0.55 * active_t)) } else { Stroke::NONE };
                                let fg = crate::motion::lerp_color(p.ink, p.coral_ink, active_t);
                                let resp = Frame::new()
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(R_SM))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new("•").color(crate::motion::lerp_color(p.muted, p.coral, active_t)).size(13.0));
                                            ui.label(RichText::new(tool.label()).font(if active { crate::theme::bold_font(13.5) } else { egui::FontId::proportional(13.5) }).color(fg));
                                        });
                                    })
                                    .response
                                    .interact(egui::Sense::click());
                                if resp.hovered() && !active {
                                    ui.painter().rect_filled(resp.rect, CornerRadius::same(R_SM), p.coral.gamma_multiply(0.08));
                                }
                                if active_t > 0.05 {
                                    let bar = egui::Rect::from_min_size(egui::pos2(resp.rect.left() + 2.0, resp.rect.center().y - 9.0 * active_t), egui::vec2(3.0, 18.0 * active_t));
                                    ui.painter().rect_filled(bar, CornerRadius::same(2), p.coral.gamma_multiply(active_t));
                                }
                                if resp.clicked() {
                                    state.open_founder_tool(tool);
                                }
                            }
                        }
                        #[cfg(not(target_os = "android"))]
                        if state.founder_hub.openwa_shortcut_enabled {
                            ui.add_space(7.0);
                            ui.label(RichText::new("INTEGRATIONS").font(crate::theme::bold_font(11.2)).color(p.muted));
                            let resp = Frame::new()
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(R_SM))
                                .inner_margin(Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("•").color(p.coral).size(12.0));
                                        ui.label(RichText::new("WhatsApp / OpenWA").color(p.ink).strong().size(13.5));
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
                            if resp.clicked() {
                                state.founder_hub.show_founder_sidebar = false;
                                state.active_section = NavSection::Comms;
                                state.comms_tab = 0;
                            }
                        }
                        return;
                    }
                    for grp in NavGroup::ALL {
                        let items: Vec<NavSection> = visible.iter().copied().filter(|s| s.group() == grp).collect();
                        if items.is_empty() { continue; }
                        ui.add_space(6.0);
                        ui.label(RichText::new(grp.label()).size(11.2).color(p.muted).strong());
                        for sec in items {
                            let active = state.active_section == sec;
                            let badge = match sec {
                                NavSection::KitchenKds => {
                                    let c = state.active_kds_count();
                                    (c > 0).then(|| c.to_string())
                                }
                                NavSection::OpsTasks | NavSection::Cashbook => {
                                    let c = state.pending_approvals_count();
                                    (c > 0 && sec == NavSection::OpsTasks).then(|| c.to_string())
                                }
                                NavSection::Pos => {
                                    let c: i32 = state.cart.iter().map(|l| l.qty).sum();
                                    (c > 0).then(|| c.to_string())
                                }
                                NavSection::Comms => {
                                    let c = state.unread_notifications();
                                    (c > 0).then(|| c.to_string())
                                }
                                _ => None,
                            };

                            let fill = if active { p.coral.gamma_multiply(0.18) } else { egui::Color32::TRANSPARENT };
                            let stroke = if active { Stroke::new(1.0, p.coral.gamma_multiply(0.55)) } else { Stroke::NONE };
                            let fg = if active { p.coral_ink } else { p.ink };

                            let resp = Frame::new()
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(CornerRadius::same(R_SM))
                                .inner_margin(Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        nav_icon(ui, sec, if active { p.coral } else { p.muted });
                                        ui.add_space(2.0);
                                        ui.label(RichText::new(sec.label()).color(fg).strong().size(13.5));
                                        if let Some(b) = badge {
                                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                                pill(ui, &b, if active { PillTone::Warn } else { PillTone::Info }, p);
                                            });
                                        }
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());

                            if resp.clicked() {
                                state.open_nav_section(sec);
                            }
                        }
                    }
                });

            ui.add_space(8.0);
            ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
                Frame::new()
                    .fill(p.surface_elev)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(RichText::new(&state.user_name).size(12.0).strong().color(p.ink));
                                ui.label(RichText::new(state.active_role.short_badge()).size(11.5).color(p.coral_ink));
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if crate::widgets::btn_secondary(ui, "Sign Out", p, 26.0).clicked() {
                                    state.authenticated = false;
                                }
                            });
                        });
                    });
            });
        });
}

pub fn render_top_bar(ui: &mut Ui, state: &mut AppState, p: &Palette, is_compact: bool) {
    let (is_open, ist_clock) = state.active_outlet_is_open_ist();
    let founder_mode = using_founder_sidebar(state);
    let compact_founder = is_compact && founder_mode;
    let can_back = state.can_go_back(compact_founder);
    let top_pad: i8 = if cfg!(target_os = "android") { 42 } else { 9 };
    egui::Panel::top("pos_top_bar")
        .frame(
            Frame::new()
                .fill(p.glass_solid)
                .stroke(Stroke::new(1.0, p.line))
                .inner_margin(Margin {
                    left: 14,
                    right: 14,
                    top: top_pad,
                    bottom: 9,
                }),
        )
        .show(ui, |ui| {
            let bar_rect = ui.max_rect();
            crate::motion::paint_liquid_border_line(
                ui.ctx(),
                ui.painter(),
                bar_rect.left(),
                bar_rect.right(),
                bar_rect.bottom(),
                p.coral,
                crate::motion::is_reduced_motion(ui.ctx()),
            );
            ui.horizontal(|ui| {
                if can_back && crate::widgets::btn_secondary(ui, "< Back", p, 32.0).clicked() {
                    state.navigate_back(compact_founder);
                }
                if is_compact {
                    brand_mark(ui, 30.0, p);
                    ui.add_space(4.0);
                    let hdr_lbl = if compact_founder && state.founder_hub.founder_home_open {
                        "All Tools"
                    } else if founder_mode {
                        state.founder_hub.active_tool.label()
                    } else {
                        state.active_section.label()
                    };
                    ui.label(RichText::new(hdr_lbl).font(crate::theme::bold_font(15.5)).color(p.ink));
                } else {
                    let hdr_lbl = if founder_mode {
                        state.founder_hub.active_tool.label()
                    } else {
                        state.active_section.label()
                    };
                    ui.label(RichText::new(hdr_lbl).font(crate::theme::bold_font(16.0)).color(p.ink));
                    pill(ui, state.active_role.short_badge(), PillTone::Info, p);
                    if state.settings.demo_mode {
                        pill(ui, "DEMO", PillTone::Warn, p);
                    }
                    if state.settings.rtl_enabled {
                        pill(ui, "RTL", PillTone::Neutral, p);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    if crate::widgets::btn_secondary(ui, "Lock", p, 30.0).clicked() {
                        state.screen_locked = true;
                        state.lock_error = None;
                    }
                    if !is_compact
                        && (state.active_role.is_super() || state.active_role == Role::Manager)
                        && crate::widgets::btn_secondary(ui, "Setup", p, 30.0).clicked()
                    {
                        state.open_onboarding_wizard();
                    }
                    let theme_lbl = match state.theme {
                        ThemeMode::Dark => "Light",
                        ThemeMode::Light => "Dark",
                    };
                    if crate::widgets::btn_secondary(ui, theme_lbl, p, 30.0).clicked() {
                        state.toggle_theme();
                    }
                    if !is_compact {
                        let reduced = crate::motion::is_reduced_motion(ui.ctx());
                        let pulse = crate::motion::pulse_phase(ui.ctx(), 2.0, reduced);
                        let (dot_r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        let dot_col = if state.online { p.ok } else { p.warn };
                        if state.online && !reduced {
                            ui.painter().circle_filled(dot_r.center(), 4.0 + pulse * 3.8, dot_col.gamma_multiply(0.32 * (1.0 - pulse)));
                        }
                        ui.painter().circle_filled(dot_r.center(), 3.8, dot_col);
                        let sync_lbl = if state.online { "Live WS" } else { "Offline" };
                        pill(ui, sync_lbl, if state.online { PillTone::Ok } else { PillTone::Warn }, p);
                        pill(
                            ui,
                            &format!("{} · {ist_clock}", if is_open { "OPEN" } else { "CLOSED" }),
                            if is_open { PillTone::Ok } else { PillTone::Bad },
                            p,
                        );
                        if crate::widgets::btn_secondary(
                            ui,
                            if state.online { "Sim Offline" } else { "Go Online" },
                            p,
                            28.0,
                        )
                        .clicked()
                        {
                            state.online = !state.online;
                        }
                    }
                });
            });

            if is_compact {
                ui.add_space(3.0);
                ui.label(
                    RichText::new(format!(
                        "{} — {}",
                        bhojantra_core::brand::OUTLET_APP_NAME,
                        bhojantra_core::brand::APP_DISPLAY_BRAND
                    ))
                    .size(11.2)
                    .color(p.muted),
                );
                // On mobile Founder, show ONLY the clean All-Icons Home Grid or ONLY the opened tool (no chip strip!)
                if !compact_founder {
                    ui.add_space(5.0);
                    render_compact_nav_strip(ui, state, p);
                }
            }
        });
}

fn render_compact_nav_strip(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let visible: Vec<NavSection> = NavSection::ALL
        .into_iter()
        .filter(|s| state.is_nav_visible(*s))
        .collect();

    ScrollArea::horizontal().id_salt("compact_nav").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if using_founder_sidebar(state) {
                let mut ft_visible: Vec<FounderTool> = FounderTool::ALL
                    .into_iter()
                    .filter(|t| state.founder_hub.is_founder_tool_enabled(*t))
                    .collect();
                ft_visible.sort_by_key(|t| t.label().to_ascii_lowercase());
                for tool in ft_visible {
                    let active = state.founder_hub.active_tool == tool;
                    if crate::widgets::chip_tab(ui, tool.label(), active, p).clicked() {
                        state.founder_hub.active_tool = tool;
                    }
                }
            } else {
                for sec in visible {
                    let active = state.active_section == sec;
                    if crate::widgets::chip_tab(ui, sec.short_label(), active, p).clicked() {
                        state.open_nav_section(sec);
                    }
                }
            }
        });
    });
}

pub fn is_compact_width(ctx: &egui::Context) -> bool {
    ctx.content_rect().width() < BREAKPOINT_RAIL_COLLAPSE
}
