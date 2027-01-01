//! Authentic macOS 26/27 System Settings experience for the BHOJANTRA desktop shell.
//! Features grouped inset cards, hairline row dividers, native-style capsule toggle switches,
//! trailing-aligned controls, live toolbar search jump results, and all 15 Settings panes.
//! Strictly desktop-only (`#[cfg(not(target_os = "android"))]`); Android `views/settings.rs` unchanged.

use crate::shell::apps::{ShellAppCtx, SidebarItem};
use crate::shell::dock::{self, DockPosition};
use crate::shell::wallpaper::WallpaperMode;
use crate::shell::ShellColors;
use crate::theme::{bold_font, Palette};
use crate::views;
use bhojantra_core::state::SettingsTab;
use bhojantra_core::{brand, Role, ThemeMode, ToastKind};
use egui::{
    pos2, vec2, Align, Button, Color32, CornerRadius, FontId, Frame, Margin, RichText,
    Sense, Stroke, Ui,
};

pub const SETTINGS_SIDEBAR: &[SidebarItem] = &[
    SidebarItem { label: "Appearance", badge_color: Color32::from_rgb(0x63, 0x63, 0x69) },
    SidebarItem { label: "Wallpaper", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
    SidebarItem { label: "Notifications", badge_color: Color32::from_rgb(0xE0, 0x52, 0x4A) },
    SidebarItem { label: "General", badge_color: Color32::from_rgb(0x78, 0x78, 0x80) },
    SidebarItem { label: "Modules & Opt-In", badge_color: Color32::from_rgb(0x5B, 0x45, 0xA8) },
    SidebarItem { label: "Tax & GST", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
    SidebarItem { label: "Printing", badge_color: Color32::from_rgb(0x6B, 0x4A, 0x3A) },
    SidebarItem { label: "Digital Menu", badge_color: Color32::from_rgb(0x8A, 0x5A, 0x00) },
    SidebarItem { label: "Security & Roles", badge_color: Color32::from_rgb(0x2E, 0x5E, 0xA8) },
    SidebarItem { label: "Language", badge_color: Color32::from_rgb(0x14, 0x72, 0x3A) },
    SidebarItem { label: "AI & Voice", badge_color: Color32::from_rgb(0x6E, 0x44, 0xB8) },
    SidebarItem { label: "Kiosk Lockdown", badge_color: Color32::from_rgb(0x4A, 0x4A, 0x52) },
    SidebarItem { label: "Service Hub", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
    SidebarItem { label: "Backups", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
    SidebarItem { label: "About & Support", badge_color: Color32::from_rgb(0xC2, 0x57, 0x1A) },
    SidebarItem { label: "Dock", badge_color: Color32::from_rgb(0x2E, 0x5E, 0xA8) },
];

pub fn sidebar_index_for(tab: SettingsTab) -> usize {
    match tab {
        SettingsTab::Appearance => 0,
        SettingsTab::General => 3,
        SettingsTab::Modules => 4,
        SettingsTab::TaxCurrency => 5,
        SettingsTab::Printing => 6,
        SettingsTab::DigitalMenu => 7,
        SettingsTab::Security => 8,
        SettingsTab::Languages => 9,
        SettingsTab::MicroLlm => 10,
        SettingsTab::Kiosk => 11,
        SettingsTab::ServiceHub => 12,
        SettingsTab::Backups => 13,
        SettingsTab::HelpSupport => 14,
    }
}

struct SearchIndexEntry {
    pane_idx: usize,
    pane_title: &'static str,
    label: &'static str,
    keywords: &'static str,
}

const SEARCH_INDEX: &[SearchIndexEntry] = &[
    SearchIndexEntry { pane_idx: 0, pane_title: "Appearance", label: "Dark / Light Mode", keywords: "theme dark light espresso cream appearance color" },
    SearchIndexEntry { pane_idx: 0, pane_title: "Appearance", label: "Liquid Glass Transparency", keywords: "glass blur clear solid opacity dock drawer" },
    SearchIndexEntry { pane_idx: 0, pane_title: "Appearance", label: "Reduce Motion", keywords: "animation motion lift accessibility" },
    SearchIndexEntry { pane_idx: 0, pane_title: "Appearance", label: "Reset Window Layout", keywords: "window reset layout position size" },
    SearchIndexEntry { pane_idx: 1, pane_title: "Wallpaper", label: "QHD Intro → 4K Hero / Custom File", keywords: "wallpaper background gif png jpg 4k animation replay pause" },
    SearchIndexEntry { pane_idx: 2, pane_title: "Notifications", label: "Order Banners & Sound", keywords: "notification alert sound banner order test macos" },
    SearchIndexEntry { pane_idx: 3, pane_title: "General", label: "Outlet Name, Address, GSTIN, FSSAI", keywords: "brand phone address fssai gstin profile outlet demo wizard onboarding" },
    SearchIndexEntry { pane_idx: 3, pane_title: "General", label: "Cash Books, Room Service & Tips", keywords: "cashbook room service tip collection" },
    SearchIndexEntry { pane_idx: 4, pane_title: "Modules & Opt-In", label: "Service Model & Feature Toggles", keywords: "modules dine in takeaway opt in preset tools" },
    SearchIndexEntry { pane_idx: 5, pane_title: "Tax & GST", label: "GST Toggle, % Rule & Currency", keywords: "gst tax cgst sgst percentage currency rupee inr hsn" },
    SearchIndexEntry { pane_idx: 6, pane_title: "Printing", label: "Thermal ESC/POS Printer & Queue", keywords: "print thermal usb lan bluetooth spooler drawer paper" },
    SearchIndexEntry { pane_idx: 7, pane_title: "Digital Menu", label: "QR Menu, Seating PIN & KDS Station", keywords: "qr menu table pin otp kds token sound delay" },
    SearchIndexEntry { pane_idx: 8, pane_title: "Security & Roles", label: "10-Role Governance & 2FA TOTP", keywords: "security role 2fa totp permission lock founder" },
    SearchIndexEntry { pane_idx: 9, pane_title: "Language", label: "Languages & RTL Preview", keywords: "language rtl hindi arabic english translation" },
    SearchIndexEntry { pane_idx: 10, pane_title: "AI & Voice", label: "Local Micro-LLM & Voice Assistant", keywords: "ai voice llm assistant offline" },
    SearchIndexEntry { pane_idx: 11, pane_title: "Kiosk Lockdown", label: "14-Policy Kiosk Lockdown", keywords: "kiosk lock seb fullscreen pin display" },
    SearchIndexEntry { pane_idx: 12, pane_title: "Service Hub", label: "Local Services & Ports", keywords: "service hub docker openwa port server" },
    SearchIndexEntry { pane_idx: 13, pane_title: "Backups", label: "Snapshots & JSON Restore", keywords: "backup export restore snapshot mariadb json" },
    SearchIndexEntry { pane_idx: 14, pane_title: "About & Support", label: "App Version & Support Email", keywords: "about support email agrigence report feedback version copyright" },
    SearchIndexEntry { pane_idx: 15, pane_title: "Dock", label: "Icon Size, Magnification, Auto-Hide & Position", keywords: "dock tray size magnification zoom auto hide position bottom left right recents bounce reorder pins" },
];

/// Role-based access gate for inner System Settings panes:
/// - Personal (all roles): Appearance, Wallpaper, Notifications, Language, About & Support, Dock
/// - Operational (Founder/Owner/Admin/Manager): General, Modules, Tax & GST, Printing, Digital Menu, AI & Voice, Service Hub
/// - Security/Admin (Founder/Owner/Admin): Security & Roles, Kiosk Lockdown, Backups
pub fn is_pane_allowed_for_role(pane_idx: usize, role: Role) -> bool {
    match pane_idx {
        0 | 1 | 2 | 9 | 14 | 15 => true,
        3 | 4 | 5 | 6 | 7 | 10 | 12 => role.is_super() || role == Role::Manager,
        8 | 11 | 13 => role.is_super(),
        _ => true,
    }
}

pub fn render(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
    let c = ctx.colors;
    let role = ctx.state.active_role;
    let p = Palette::for_mode(ctx.state.theme, ctx.state.settings.glass_intensity);
    let q = ctx.search_query.trim().to_lowercase();

    // Instant macOS System Settings-style search results (strictly filtered by active role!).
    if !q.is_empty() {
        pane_header(ui, "Search Results", &format!("Matches for \"{}\"", ctx.search_query.trim()), c);
        let hits: Vec<&SearchIndexEntry> = SEARCH_INDEX
            .iter()
            .filter(|e| {
                is_pane_allowed_for_role(e.pane_idx, role)
                    && (e.label.to_lowercase().contains(&q)
                        || e.pane_title.to_lowercase().contains(&q)
                        || e.keywords.to_lowercase().contains(&q))
            })
            .collect();
        if hits.is_empty() {
            inset_group(ui, c, |ui| {
                ui.label(RichText::new("No matching settings found.").size(13.5).color(c.muted));
            });
        } else {
            inset_group(ui, c, |ui| {
                for (i, hit) in hits.iter().enumerate() {
                    if i > 0 {
                        hairline(ui, c);
                    }
                    let clicked = ui
                        .horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(hit.label).font(bold_font(13.5)).color(c.ink));
                                ui.label(RichText::new(hit.pane_title).size(12.0).color(c.muted));
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                mac_button(ui, "Open", false, c).clicked()
                            })
                            .inner
                        })
                        .inner;
                    if clicked {
                        ctx.actions.jump_settings_sidebar = Some(hit.pane_idx);
                    }
                }
            });
        }
        ui.add_space(12.0);
        return;
    }

    if !is_pane_allowed_for_role(ctx.active_sidebar, role) {
        pane_header(ui, "Restricted Setting", "This configuration pane requires higher permissions.", c);
        let scope = if role == Role::Manager {
            "personal and outlet-operations settings"
        } else {
            "personal settings (Appearance, Wallpaper, Notifications, Language, Dock, About & Support)"
        };
        inset_group(ui, c, |ui| {
            ui.label(
                RichText::new(format!("Role '{}' only has access to {}.", role.label(), scope))
                    .size(13.0)
                    .color(c.muted),
            );
        });
        return;
    }

    match ctx.active_sidebar {
        0 => render_appearance(ui, ctx, c),
        1 => render_wallpaper(ui, ctx, c),
        2 => render_notifications(ui, ctx, c),
        3 => render_general(ui, ctx, c),
        4 => {
            pane_header(ui, "Modules & Opt-In", "Pick a service model and enable only the tools your outlet needs.", c);
            views::modules_ui::render_service_mode_presets(ui, ctx.state, &p);
            ui.add_space(10.0);
            views::modules_ui::render_all_tools_selector(ui, ctx.state, &p);
            ui.add_space(10.0);
            views::modules_ui::render_full_matrix(ui, ctx.state, &p);
        }
        5 => render_tax_gst(ui, ctx, &p, c),
        6 => render_printing(ui, ctx, c),
        7 => render_digital_menu(ui, ctx, c),
        8 => render_security(ui, ctx, c),
        9 => render_language(ui, ctx, c),
        10 => {
            pane_header(ui, "AI & Voice", "Local offline Micro-LLM assistant and voice presets.", c);
            views::micro_llm_ui::render_tab(ui, ctx.state, &p);
        }
        11 => {
            pane_header(ui, "Kiosk Lockdown", "14-policy kiosk lockdown and supervisor exit PIN.", c);
            views::kiosk_ui::render(ui, ctx.state, &p);
        }
        12 => {
            pane_header(ui, "Service Hub", "Honest status and controls for bundled local services.", c);
            views::service_hub_ui::render(ui, ctx.state, &p);
        }
        13 => render_backups(ui, ctx, c),
        14 => render_about_support(ui, ctx, c),
        _ => render_dock_settings(ui, ctx, c),
    }
}

// ── Individual macOS System Settings Panes ───────────────────────────────────

fn render_dock_settings(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(
        ui,
        "Dock",
        "Customize icon size, wave magnification, screen edge position, auto-hide, recents, and launch bounce.",
        c,
    );

    group_label(ui, "Size & Magnification", c);
    inset_group(ui, c, |ui| {
        let mut sz = ctx.dock.icon_size;
        row_shell(
            ui,
            "Icon Size",
            "Drag the Dock divider hairline or adjust resting size here (24–64 px).",
            |ui| {
                ui.allocate_ui_with_layout(
                    vec2(246.0, 28.0),
                    egui::Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().slider_width = 148.0;
                        ui.label(RichText::new("Small").size(12.0).color(c.muted));
                        if ui
                            .add(
                                egui::Slider::new(&mut sz, dock::MIN_ICON_SIZE..=dock::MAX_ICON_SIZE)
                                    .show_value(false),
                            )
                            .changed()
                        {
                            ctx.actions.dock_icon_size_change = Some(sz);
                        }
                        ui.label(RichText::new(format!("{sz:.0} px")).font(bold_font(12.5)).color(c.ink));
                    },
                );
            },
            c,
        );
        hairline(ui, c);
        let mut mag_on = ctx.dock.magnification;
        if toggle_row(
            ui,
            "Magnification",
            "Smoothly enlarge icons in a wave beneath the pointer.",
            &mut mag_on,
            c,
        ) {
            ctx.actions.dock_magnification_change = Some(mag_on);
        }
        if mag_on {
            hairline(ui, c);
            let mut ms = ctx.dock.mag_scale;
            row_shell(
                ui,
                "Magnification Strength",
                "Peak zoom multiplier when hovering directly over an icon.",
                |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(210.0, 28.0),
                        egui::Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().slider_width = 148.0;
                            if ui
                                .add(
                                    egui::Slider::new(&mut ms, dock::MIN_MAG_SCALE..=dock::MAX_MAG_SCALE)
                                        .show_value(false),
                                )
                                .changed()
                            {
                                ctx.actions.dock_mag_scale_change = Some(ms);
                            }
                            ui.label(RichText::new(format!("{ms:.2}×")).font(bold_font(12.5)).color(c.ink));
                        },
                    );
                },
                c,
            );
        }
    });

    group_label(ui, "Position & Behavior", c);
    inset_group(ui, c, |ui| {
        row_shell(
            ui,
            "Position on screen",
            "Anchor the floating Liquid Glass Dock to the bottom, left, or right edge.",
            |ui| {
                ui.allocate_ui_with_layout(
                    vec2(204.0, 34.0),
                    egui::Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for pos in [DockPosition::Bottom, DockPosition::Left, DockPosition::Right] {
                            if segmented_pill(ui, pos.label(), ctx.dock.position == pos, c) {
                                ctx.actions.dock_position_change = Some(pos);
                            }
                        }
                    },
                );
            },
            c,
        );
        hairline(ui, c);
        let mut auto_hide = ctx.dock.auto_hide;
        if toggle_row(
            ui,
            "Automatically hide and show the Dock",
            "Slides out of the way to give windows full screen space; move pointer to the edge to reveal.",
            &mut auto_hide,
            c,
        ) {
            ctx.actions.dock_auto_hide_change = Some(auto_hide);
        }
        hairline(ui, c);
        let mut anim_open = ctx.dock.animate_opening;
        if toggle_row(
            ui,
            "Animate opening applications",
            "Plays a short damped bounce when launching or restoring an app from the Dock.",
            &mut anim_open,
            c,
        ) {
            ctx.actions.dock_animate_opening_change = Some(anim_open);
        }
        hairline(ui, c);
        let mut show_recents = ctx.dock.show_recents;
        if toggle_row(
            ui,
            "Show recent & unpinned apps in Dock",
            "Displays open unpinned apps like Workspace after a divider.",
            &mut show_recents,
            c,
        ) {
            ctx.actions.dock_show_recents_change = Some(show_recents);
        }
    });

    group_label(ui, "Pinned Apps & Order", c);
    inset_group(ui, c, |ui| {
        row_shell(
            ui,
            "Reset Dock Order & Pins",
            "Drag any pinned icon to reorder, or right-click for Keep/Remove options. Reset restores all 11 core apps.",
            |ui| {
                if mac_button(ui, "Reset Dock", false, c).clicked() {
                    ctx.actions.dock_reset_order = true;
                }
            },
            c,
        );
    });
}

fn render_appearance(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    let is_dark = ctx.state.theme == ThemeMode::Dark;
    pane_header(ui, "Appearance", "Customize theme polarity, Liquid Glass opacity, motion, and window layout.", c);

    group_label(ui, "Theme", c);
    inset_group(ui, c, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Interface Style").font(bold_font(13.5)).color(c.ink));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if segmented_pill(ui, "Light", !is_dark, c) {
                    ctx.state.theme = ThemeMode::Light;
                }
                if segmented_pill(ui, "Dark", is_dark, c) {
                    ctx.state.theme = ThemeMode::Dark;
                }
            });
        });
    });

    group_label(ui, "Liquid Glass", c);
    inset_group(ui, c, |ui| {
        let mut gs = ctx.wallpaper.glass_solidity;
        row_shell(ui, "Surface Solidity", "Adjust Dock, Menu Bar, Notification Center & App Drawer from Clear to Solid.", |ui| {
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new("Clear").size(12.0).color(c.muted));
                if ui.add(egui::Slider::new(&mut gs, 0.25..=0.95).show_value(false)).changed() {
                    ctx.actions.glass_solidity_change = Some(gs);
                }
                ui.label(RichText::new(format!("{:.0}%", gs * 100.0)).font(bold_font(12.5)).color(c.ink));
            });
        }, c);
        hairline(ui, c);
        let mut gi = ctx.state.settings.glass_intensity;
        row_shell(ui, "Content Card Density", "Controls frosting inside workspace cards and modals.", |ui| {
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Slider::new(&mut gi, 0.35..=1.0).show_value(false));
                ui.label(RichText::new(format!("{:.0}%", gi * 100.0)).font(bold_font(12.5)).color(c.ink));
            });
            ctx.state.settings.glass_intensity = gi;
        }, c);
    });

    group_label(ui, "Accessibility & Windows", c);
    inset_group(ui, c, |ui| {
        toggle_row(ui, "Reduce Motion", "Skips the startup animation, dock wave magnification, and hover lifts.", &mut ctx.state.settings.reduced_motion, c);
        hairline(ui, c);
        row_shell(ui, "Auto-Arrange Open Windows", "Tile all open windows neatly without overlap across the desktop.", |ui| {
            if mac_button(ui, "Arrange Windows", true, c).clicked() {
                ctx.actions.auto_arrange = true;
            }
        }, c);
        hairline(ui, c);
        row_shell(ui, "Reset Window Layout", "Close open windows and return cleanly to the desktop.", |ui| {
            if mac_button(ui, "Reset Layout", false, c).clicked() {
                ctx.actions.reset_layout = true;
            }
        }, c);
    });
}

fn render_wallpaper(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Wallpaper", "Choose the desktop background. The intro animation plays once on launch and rests on the 4K hero.", c);

    group_label(ui, "Desktop Background", c);
    inset_group(ui, c, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (mode, lbl) in [
                (WallpaperMode::AnimatedDefault, "QHD Intro → 4K Hero"),
                (WallpaperMode::StaticGradient, "Static Gradient"),
                (WallpaperMode::CustomFile, "Custom File"),
            ] {
                if segmented_pill(ui, lbl, ctx.wallpaper.mode == mode, c) {
                    ctx.actions.wallpaper_mode_change = Some(mode);
                }
            }
        });
        hairline(ui, c);
        row_shell(ui, "Custom Wallpaper File", if ctx.wallpaper.custom_path.is_empty() { "GIF, PNG, or JPEG" } else { "Selected custom file" }, |ui| {
            if mac_button(ui, "Choose File…", false, c).clicked() {
                ctx.actions.pick_custom_wallpaper = true;
            }
        }, c);
        if !ctx.wallpaper.custom_path.is_empty() {
            ui.label(RichText::new(&ctx.wallpaper.custom_path).font(FontId::monospace(11.5)).color(c.muted));
        }
        if ctx.wallpaper.mode != WallpaperMode::StaticGradient {
            hairline(ui, c);
            let lbl = if ctx.wallpaper.finished_once {
                "Replay Animation"
            } else if ctx.wallpaper.paused {
                "Resume"
            } else {
                "Pause"
            };
            let status_sub = if ctx.wallpaper.finished_once {
                "Showing resting 4K hero frame (0% idle CPU)."
            } else if ctx.wallpaper.paused {
                "Intro animation is paused."
            } else {
                "Playing intro sequence once…"
            };
            row_shell(ui, "Intro Playback", status_sub, |ui| {
                if mac_button(ui, lbl, true, c).clicked() {
                    ctx.actions.toggle_wallpaper_pause = true;
                }
            }, c);
        }
        if let Some(err) = &ctx.wallpaper.last_error {
            ui.add_space(6.0);
            ui.label(RichText::new(err).size(12.5).color(Color32::from_rgb(0xE0, 0x52, 0x4A)));
        }
    });
}

fn render_notifications(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Notifications", "Get notified immediately on every new POS, QR Menu, or WhatsApp order.", c);

    group_label(ui, "Order Alerts", c);
    inset_group(ui, c, |ui| {
        let mut sys_on = ctx.wallpaper.system_notifications;
        if toggle_row(ui, "macOS Banner & Sound", "Also deliver native system notifications with chime on incoming orders.", &mut sys_on, c) {
            ctx.actions.toggle_system_notifications = Some(sys_on);
        }
        hairline(ui, c);
        toggle_row(ui, "KDS Delay Sound", "Chime alert inside Kitchen Display when tickets arrive.", &mut ctx.state.settings.kds_sound_enabled, c);
        hairline(ui, c);
        row_shell(ui, "Preview Notification", "Send a sample Liquid Glass order banner to the top-right corner.", |ui| {
            if mac_button(ui, "Send Test Alert", true, c).clicked() {
                ctx.actions.send_test_notification = true;
            }
        }, c);
    });
}

fn render_general(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "General", "Outlet identity, statutory registration numbers, and workspace setup.", c);

    group_label(ui, "Outlet Profile", c);
    inset_group(ui, c, |ui| {
        text_row(ui, "Outlet / Brand Name", &mut ctx.state.settings.app_name, c);
        hairline(ui, c);
        text_row(ui, "Street Address", &mut ctx.state.settings.address, c);
        hairline(ui, c);
        text_row(ui, "Contact Phone", &mut ctx.state.settings.phone, c);
        hairline(ui, c);
        text_row(ui, "GSTIN / Tax ID", &mut ctx.state.settings.tax_id, c);
        hairline(ui, c);
        text_row(ui, "FSSAI License", &mut ctx.state.settings.fssai_no, c);
    });

    group_label(ui, "Operations", c);
    inset_group(ui, c, |ui| {
        let mut changed = false;
        changed |= toggle_row(ui, "Cash Books / Shift Registers", "Track drawer open/close and cash variance.", &mut ctx.state.settings.capabilities.cashbooks_enabled, c);
        hairline(ui, c);
        changed |= toggle_row(ui, "Guest Rooms & Room Service", "Enable room-charge billing and room status.", &mut ctx.state.settings.capabilities.room_service_enabled, c);
        hairline(ui, c);
        changed |= toggle_row(ui, "Customer Tips", "Offer tip collection during checkout.", &mut ctx.state.settings.capabilities.tips_enabled, c);
        hairline(ui, c);
        toggle_row(ui, "Sandbox / DEMO_MODE Banner", "Displays sandbox badge and enables demo helpers.", &mut ctx.state.settings.demo_mode, c);
        if changed {
            ctx.state.settings.capabilities.guest_rooms_enabled = ctx.state.settings.capabilities.room_service_enabled;
            ctx.state.sync_capabilities_state();
        }
    });

    ui.horizontal(|ui| {
        if mac_button(ui, "Save General Settings", true, c).clicked() {
            ctx.state.push_toast(ToastKind::Success, "General settings saved");
        }
        ui.add_space(8.0);
        if mac_button(ui, "Launch Onboarding Wizard", false, c).clicked() {
            ctx.state.open_onboarding_wizard();
        }
    });
}

fn render_tax_gst(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, p: &Palette, c: &ShellColors) {
    pane_header(ui, "Tax & GST", "Configure optional GST billing, % slabs, and Indian currency formatting.", c);
    let w = (ui.available_width() - 28.0).max(240.0);
    views::onboarding::render_gst_rule_card(ui, ctx.state, p, w);
    ui.add_space(12.0);
    group_label(ui, "Currency & Advanced", c);
    inset_group(ui, c, |ui| {
        text_row(ui, "Currency Symbol", &mut ctx.state.settings.currency_symbol, c);
        hairline(ui, c);
        toggle_row(ui, "Symbol on Left", "Format prices as ₹120.00 instead of 120.00₹.", &mut ctx.state.settings.currency_on_left, c);
        hairline(ui, c);
        toggle_row(ui, "Item-Based Taxation", "Use per-item HSN / GST slab overrides when present.", &mut ctx.state.settings.item_based_tax, c);
    });
}

fn render_printing(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Printing", "Thermal ESC/POS receipts, kitchen tickets, cash-drawer pulse, and print queue.", c);

    group_label(ui, "Transport", c);
    inset_group(ui, c, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for tr in ["LAN TCP (9100)", "USB Serial", "Bluetooth Serial", "OS Spooler"] {
                if segmented_pill(ui, tr, ctx.state.settings.printer.transport == tr, c) {
                    ctx.state.settings.printer.transport = tr.into();
                }
            }
        });
        hairline(ui, c);
        text_row(ui, "Printer Name", &mut ctx.state.settings.printer.name, c);
        hairline(ui, c);
        text_row(ui, "Target Endpoint", &mut ctx.state.draft_printer_target, c);
        hairline(ui, c);
        text_row(ui, "Paper Size", &mut ctx.state.settings.printer.paper_size, c);
    });

    group_label(ui, "Behavior", c);
    inset_group(ui, c, |ui| {
        toggle_row(ui, "Auto-Print Bill on Checkout", "Send ESC/POS receipt automatically after payment.", &mut ctx.state.settings.printer.auto_print, c);
        hairline(ui, c);
        toggle_row(ui, "Kick Cash Drawer on Cash Sales", "Emit drawer open pulse for cash transactions.", &mut ctx.state.settings.printer.open_drawer_on_cash, c);
        hairline(ui, c);
        let online_txt = if ctx.state.settings.printer.online { "Agent Ready" } else { "Offline" };
        row_shell(ui, "Connection Test", online_txt, |ui| {
            if mac_button(ui, "Send Test Print", true, c).clicked() {
                ctx.state.test_print_connection();
            }
        }, c);
    });

    group_label(ui, &format!("Recent Queue ({})", ctx.state.print_queue.jobs.len()), c);
    inset_group(ui, c, |ui| {
        if ctx.state.print_queue.jobs.is_empty() {
            ui.label(RichText::new("No print jobs queued.").size(13.0).color(c.muted));
        } else {
            for (i, j) in ctx.state.print_queue.jobs.iter().take(6).enumerate() {
                if i > 0 {
                    hairline(ui, c);
                }
                ui.label(
                    RichText::new(format!("#{} · {} · {} · {} B · {}", j.id, j.kind.label(), j.reference, j.payload_bytes, j.status.label()))
                        .font(FontId::monospace(12.0))
                        .color(c.muted),
                );
            }
        }
    });
}

fn render_digital_menu(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Digital Menu & KDS", "QR ordering access, table seating PIN expiry, and kitchen display alerts.", c);

    group_label(ui, "Public QR Ordering", c);
    inset_group(ui, c, |ui| {
        let mut ch = false;
        ch |= toggle_row(ui, "Public QR Digital Menu", "Allow guests to browse and order via QR link.", &mut ctx.state.settings.capabilities.qr_digital_menu_enabled, c);
        hairline(ui, c);
        ch |= toggle_row(ui, "Table Seating PIN", "Require 6-digit PIN before dine-in QR orders submit.", &mut ctx.state.settings.capabilities.table_seating_pin_enabled, c);
        hairline(ui, c);
        ch |= toggle_row(ui, "Email OTP Verification", "Verify guest email on remote orders.", &mut ctx.state.settings.capabilities.qr_email_otp_enabled, c);
        if ch {
            ctx.state.sync_capabilities_state();
        }
        hairline(ui, c);
        row_shell(ui, "Seating PIN TTL", "Hours before active table PINs expire.", |ui| {
            let mut h = ctx.state.settings.seating_pin_max_hours;
            ui.add(egui::Slider::new(&mut h, 1..=72).suffix(" h"));
            ctx.state.settings.seating_pin_max_hours = h;
        }, c);
    });

    group_label(ui, "Kitchen Display Station", c);
    inset_group(ui, c, |ui| {
        toggle_row(ui, "Lock KDS Behind PIN", "Require station PIN (or master code) to open KDS.", &mut ctx.state.settings.kds_pin_enabled, c);
        hairline(ui, c);
        row_shell(ui, "Delay Alert Threshold", "Highlight tickets waiting past this duration.", |ui| {
            let mut m = ctx.state.settings.kds_delay_minutes;
            ui.add(egui::Slider::new(&mut m, 2..=60).suffix(" min"));
            ctx.state.settings.kds_delay_minutes = m;
        }, c);
        hairline(ui, c);
        let tok = ctx.state.settings.kds_url_token.clone();
        row_shell(ui, "KDS Station Token", &tok, |ui| {
            if mac_button(ui, "Rotate Token", false, c).clicked() {
                ctx.state.regenerate_kds_token();
            }
        }, c);
    });
}

fn render_security(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Security & Roles", "Two-factor enforcement, session lock, and all 10 workspace roles.", c);

    group_label(ui, "Authentication", c);
    inset_group(ui, c, |ui| {
        if toggle_row(ui, "Enforce TOTP 2FA", "Require RFC 6238 authenticator codes for all roles except Waiter & Kitchen.", &mut ctx.state.settings.capabilities.totp_2fa_enabled, c) {
            ctx.state.sync_capabilities_state();
        }
        hairline(ui, c);
        row_shell(ui, "Lock Session Now", "Display lock screen while keeping open work alive.", |ui| {
            if mac_button(ui, "Lock Screen", false, c).clicked() {
                ctx.state.screen_locked = true;
            }
        }, c);
    });

    group_label(ui, "2FA Authenticator QR (Setup or Change Anytime)", c);
    let pal = crate::shell::apps::view_palette(ctx.state);
    inset_group(ui, c, |ui| {
        crate::views::totp_qr_ui::render_totp_qr_inner(
            ui,
            ctx.state,
            &pal,
            "Scan QR with Authenticator App",
        );
    });

    group_label(ui, "Role Access Matrix (10 Roles)", c);
    inset_group(ui, c, |ui| {
        for (i, role) in Role::ALL.iter().copied().enumerate() {
            if i > 0 {
                hairline(ui, c);
            }
            let active = ctx.state.active_role == role;
            let mut tags = vec![role.short_badge()];
            if role.is_global_access() {
                tags.push("ALL OUTLETS");
            }
            if role.requires_2fa() {
                tags.push("2FA");
            } else {
                tags.push("NO 2FA");
            }
            let sub = tags.join(" · ");
            row_shell(ui, role.label(), &sub, |ui| {
                if mac_button(ui, if active { "Active" } else { "Preview" }, active, c).clicked() && !active {
                    ctx.state.switch_role(role);
                }
            }, c);
        }
    });
}

fn render_language(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Language & Region", "Switch app language, RTL layout preview, and localized UI strings.", c);

    group_label(ui, "Display Language", c);
    inset_group(ui, c, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for lp in &ctx.state.languages {
                if segmented_pill(ui, &lp.name, ctx.state.settings.active_lang == lp.code, c) {
                    ctx.state.settings.active_lang = lp.code.clone();
                    ctx.state.settings.rtl_enabled = lp.rtl;
                }
            }
        });
        hairline(ui, c);
        toggle_row(ui, "Right-to-Left (RTL) Preview", "Mirrors text flow for Arabic and Hebrew locales.", &mut ctx.state.settings.rtl_enabled, c);
    });

    if let Some(lp) = ctx.state.languages.iter_mut().find(|l| l.code == ctx.state.settings.active_lang) {
        group_label(ui, &format!("Strings · {}", lp.name), c);
        inset_group(ui, c, |ui| {
            for (i, (k, v)) in lp.entries.iter_mut().enumerate() {
                if i > 0 {
                    hairline(ui, c);
                }
                text_row(ui, k.as_str(), v, c);
            }
        });
    }
}

fn render_backups(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "Backups", "Export and restore atomic JSON snapshots of your outlet configuration and records.", c);

    group_label(ui, "Actions", c);
    inset_group(ui, c, |ui| {
        row_shell(ui, "Create Snapshot", "Generates a portable JSON backup of current workspace state.", |ui| {
            if mac_button(ui, "Export Snapshot", true, c).clicked() {
                ctx.state.create_backup_snapshot();
            }
        }, c);
        if !ctx.state.draft_snapshot_json.is_empty() {
            hairline(ui, c);
            row_shell(ui, "Restore Snapshot", "Re-applies the latest exported snapshot JSON.", |ui| {
                if mac_button(ui, "Restore Latest", false, c).clicked() {
                    let raw = ctx.state.draft_snapshot_json.clone();
                    if let Err(e) = ctx.state.restore_snapshot_json(&raw) {
                        ctx.state.push_toast(ToastKind::Error, e);
                    }
                }
            }, c);
        }
    });

    group_label(ui, "Snapshot History", c);
    inset_group(ui, c, |ui| {
        for (i, b) in ctx.state.backups.iter().enumerate() {
            if i > 0 {
                hairline(ui, c);
            }
            let sub = format!("{} · {} · {}", b.kind, b.size, b.created_at);
            row_shell(ui, &b.name, &sub, |_ui| {}, c);
        }
    });
}

fn render_about_support(ui: &mut Ui, ctx: &mut ShellAppCtx<'_>, c: &ShellColors) {
    pane_header(ui, "About & Support", "Application version, ownership, and direct Agrigence support.", c);

    group_label(ui, "Application", c);
    inset_group(ui, c, |ui| {
        row_shell(ui, brand::OUTLET_APP_NAME, brand::APP_DISPLAY_BRAND, |ui| {
            ui.label(RichText::new("v1.0.0").font(FontId::monospace(12.5)).color(c.muted));
        }, c);
        hairline(ui, c);
        row_shell(ui, "Support & Issue Email", brand::SUPPORT_EMAIL, |ui| {
            if mac_button(ui, "Copy Email", false, c).clicked() {
                ui.ctx().copy_text(brand::SUPPORT_EMAIL.to_owned());
                ctx.state.push_toast(ToastKind::Success, "Copied info@agrigence.in");
            }
        }, c);
        hairline(ui, c);
        ui.label(RichText::new(brand::COPYRIGHT_NOTICE).size(12.2).color(c.muted));
    });

    group_label(ui, "Report an Issue", c);
    inset_group(ui, c, |ui| {
        text_row(ui, "Subject", &mut ctx.state.draft_comms_subject, c);
        hairline(ui, c);
        row_shell(ui, "Send Report", "Queues feedback report addressed to info@agrigence.in.", |ui| {
            if mac_button(ui, "Queue Report", true, c).clicked() {
                let prev = ctx.state.draft_comms_recipient.clone();
                ctx.state.draft_comms_recipient = brand::SUPPORT_EMAIL.to_owned();
                ctx.state.dispatch_test_comms("Support Report");
                ctx.state.draft_comms_recipient = prev;
            }
        }, c);
    });
}

// ── Reusable macOS 26/27 Inset Grouped Widgets ───────────────────────────────

fn pane_header(ui: &mut Ui, title: &str, subtitle: &str, c: &ShellColors) {
    ui.label(RichText::new(title).font(bold_font(21.0)).color(c.ink));
    ui.add_space(2.0);
    ui.label(RichText::new(subtitle).size(13.0).color(c.muted));
    ui.add_space(14.0);
}

fn group_label(ui: &mut Ui, title: &str, c: &ShellColors) {
    ui.add_space(4.0);
    ui.label(RichText::new(format!("  {title}")).font(bold_font(12.5)).color(c.muted));
    ui.add_space(5.0);
}

fn inset_group(ui: &mut Ui, c: &ShellColors, body: impl FnOnce(&mut Ui)) {
    let resp = Frame::new()
        .fill(c.content_card)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
    // Whisper-thin top specular sheen line matching macOS 26 Tahoe Liquid Glass elevation
    let r = resp.response.rect;
    ui.painter().line_segment(
        [pos2(r.left() + 14.0, r.top() + 0.8), pos2(r.right() - 14.0, r.top() + 0.8)],
        Stroke::new(0.85, Color32::from_white_alpha(if c.is_dark { 28 } else { 115 })),
    );
    ui.add_space(12.0);
}

fn hairline(ui: &mut Ui, c: &ShellColors) {
    ui.add_space(8.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, c.border_subtle));
    ui.add_space(8.0);
}

/// Auto-arranging responsive Settings row:
/// - Wide (`>= 520 px`): crisp 2-column macOS layout with wrapped left text never colliding with trailing control.
/// - Narrow (`< 520 px`): automatically stacks title/subtitle above the control cleanly.
fn row_shell(ui: &mut Ui, title: &str, subtitle: &str, trailing: impl FnOnce(&mut Ui), c: &ShellColors) {
    let avail = ui.available_width();
    if avail < 520.0 {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(RichText::new(title).font(bold_font(13.5)).color(c.ink));
            if !subtitle.is_empty() {
                ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(c.muted)).wrap());
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                trailing(ui);
            });
        });
    } else {
        let left_max = (avail - 236.0).max(160.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(vec2(left_max, 0.0), egui::Layout::top_down(Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(egui::Label::new(RichText::new(title).font(bold_font(13.5)).color(c.ink)).wrap());
                if !subtitle.is_empty() {
                    ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(c.muted)).wrap());
                }
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                trailing(ui);
            });
        });
    }
}

/// Auto-arranging text field row: stacks vertically when narrow, right-aligns proportionally when wide.
fn text_row(ui: &mut Ui, label: &str, value: &mut String, c: &ShellColors) {
    let avail = ui.available_width();
    let field_w = if avail < 460.0 {
        (avail - 24.0).max(140.0)
    } else {
        (avail * 0.48).clamp(160.0, 290.0)
    };
    let draw_input = |ui: &mut Ui, value: &mut String| {
        Frame::new()
            .fill(c.content_elev)
            .stroke(Stroke::new(1.0, c.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.add_sized(
                    vec2(field_w, 18.0),
                    egui::TextEdit::singleline(value)
                        .frame(Frame::NONE)
                        .text_color(c.ink)
                        .font(FontId::proportional(13.0)),
                );
            });
    };
    if avail < 460.0 {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new(label).font(bold_font(13.5)).color(c.ink));
            draw_input(ui, value);
        });
    } else {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).font(bold_font(13.5)).color(c.ink));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                draw_input(ui, value);
            });
        });
    }
}

/// Authentic macOS capsule toggle switch (`40 × 22 px`) with auto-wrapping left description.
fn toggle_row(ui: &mut Ui, title: &str, subtitle: &str, value: &mut bool, c: &ShellColors) -> bool {
    let mut changed = false;
    let avail = ui.available_width();
    let left_max = (avail - 58.0).max(140.0);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(vec2(left_max, 0.0), egui::Layout::top_down(Align::LEFT), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(RichText::new(title).font(bold_font(13.5)).color(c.ink)).wrap());
            if !subtitle.is_empty() {
                ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(c.muted)).wrap());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
            if resp.clicked() {
                *value = !*value;
                changed = true;
            }
            let bg = if *value {
                c.accent
            } else if c.is_dark {
                Color32::from_white_alpha(48)
            } else {
                Color32::from_black_alpha(38)
            };
            ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
            let knob_x = if *value { rect.right() - 11.0 } else { rect.left() + 11.0 };
            ui.painter().circle_filled(pos2(knob_x, rect.center().y), 8.5, Color32::WHITE);
        });
    });
    changed
}

fn segmented_pill(ui: &mut Ui, label: &str, active: bool, c: &ShellColors) -> bool {
    let btn = Button::new(
        RichText::new(label)
            .font(bold_font(12.5))
            .color(if active { Color32::WHITE } else { c.ink }),
    )
    .fill(if active { c.accent } else { c.content_elev })
    .stroke(Stroke::new(1.0, if active { c.accent } else { c.border }))
    .corner_radius(CornerRadius::same(10))
    .min_size(vec2(0.0, 32.0));
    ui.add(btn).clicked()
}

fn mac_button(ui: &mut Ui, label: &str, primary: bool, c: &ShellColors) -> egui::Response {
    let btn = Button::new(
        RichText::new(label)
            .font(bold_font(12.8))
            .color(if primary { Color32::WHITE } else { c.ink }),
    )
    .fill(if primary { c.accent } else { c.content_elev })
    .stroke(Stroke::new(1.0, if primary { c.accent } else { c.border }))
    .corner_radius(CornerRadius::same(9))
    .min_size(vec2(0.0, 32.0));
    ui.add(btn)
}
