//! Complete Founder / Owner 27-tool UI router matching the exact 5-group console:
//! WORKSPACE, OPERATIONS, FINANCE, ADMINISTRATION, ONBOARDING.
//! Reuses rich existing views where present and provides full interactive views
//! for every newly added `/v1/founder/*` backend tool.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, glass_card, pill, section_header, PillTone,
};
use bhojantra_core::founder::{
    AgreementDraft, DailySheetDraft, FounderGroup, FounderTool, OutletAuditDraft, R2ObjectDraft,
};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ApprovalStatus, Role, ToastKind};
use egui::{pos2, vec2, Align, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

/// Clean mobile-first Founder landing page showing every enabled tool icon
/// grouped by section (`WORKSPACE`, `OPERATIONS`, `FINANCE`, `ADMINISTRATION`, `ONBOARDING`).
/// Tapping any icon opens ONLY that tool's focused view with a `← Back` button.
pub fn render_mobile_home_grid(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    let cols = if avail >= 620.0 {
        4
    } else if avail >= 320.0 {
        3
    } else {
        2
    };
    let gap = 10.0;
    let tile_w = ((avail - gap * (cols - 1) as f32) / cols as f32).max(94.0);
    let (ft_on, ft_total) = state.founder_hub.enabled_founder_tool_count();

    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new("Founder Console").font(crate::theme::bold_font(22.0)).color(p.ink));
            ui.label(RichText::new("Tap any icon to open its workspace.").size(13.0).color(p.muted));
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            pill(ui, &format!("{ft_on}/{ft_total} Tools"), PillTone::Ok, p);
        });
    });
    ui.add_space(10.0);

    let mut opened: Option<FounderTool> = None;
    let mut tile_idx = 0usize;
    for grp in FounderGroup::ALL {
        let mut grp_tools: Vec<FounderTool> = FounderTool::ALL
            .into_iter()
            .filter(|t| t.group() == grp && state.founder_hub.is_founder_tool_enabled(*t))
            .collect();
        grp_tools.sort_by_key(|t| t.label().to_ascii_lowercase());
        if grp_tools.is_empty() {
            continue;
        }
        ui.label(RichText::new(grp.label()).font(crate::theme::bold_font(12.0)).color(p.coral_ink));
        ui.add_space(4.0);
        for row in grp_tools.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &tool in row {
                    let badge = founder_tool_badge(state, tool);
                    if icon_tile(ui, tool, badge.as_deref(), tile_w, tile_idx, p).clicked() {
                        opened = Some(tool);
                    }
                    tile_idx += 1;
                }
            });
            ui.add_space(gap);
        }
        ui.add_space(6.0);
    }

    // Desktop narrow window shortcut (excluded on Android by AGENTS.md policy)
    #[cfg(not(target_os = "android"))]
    if state.founder_hub.openwa_shortcut_enabled {
        ui.label(RichText::new("INTEGRATIONS").font(crate::theme::bold_font(12.0)).color(p.coral_ink));
        ui.add_space(4.0);
        if btn_secondary(ui, "WhatsApp / OpenWA Accounts", p, 42.0).clicked() {
            state.founder_hub.show_founder_sidebar = false;
            state.open_nav_section(bhojantra_core::NavSection::Comms);
            state.comms_tab = 0;
        }
        ui.add_space(8.0);
    }

    if let Some(tool) = opened {
        state.open_founder_tool(tool);
    }
}

fn founder_tool_badge(state: &AppState, tool: FounderTool) -> Option<String> {
    match tool {
        FounderTool::Approvals | FounderTool::StaffRequests => {
            let n = state.pending_approvals_count();
            (n > 0).then(|| n.to_string())
        }
        FounderTool::Outlets => Some(state.outlets.len().to_string()),
        FounderTool::DailySheets => Some(state.founder_hub.daily_sheets.len().to_string()),
        FounderTool::OnboardingRecords => {
            let n = state.onboarding_drafts.iter().filter(|o| o.status == ApprovalStatus::Pending).count();
            (n > 0).then(|| n.to_string())
        }
        _ => None,
    }
}

fn icon_tile(
    ui: &mut Ui,
    tool: FounderTool,
    badge: Option<&str>,
    width: f32,
    index: usize,
    p: &Palette,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let reduced = crate::motion::is_reduced_motion(&ctx);
    let (stag_y, stag_alpha, stag_scale) = crate::motion::stagger_reveal(&ctx, "founder_grid", index, reduced);

    let height = 98.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let (hv, pr) = crate::motion::animate_hover_press(&ctx, resp.id.with(tool), resp.hovered(), resp.is_pointer_button_down_on(), reduced);
    if resp.clicked() {
        let origin = resp.interact_pointer_pos().unwrap_or(rect.center());
        crate::motion::trigger_ripple(&ctx, resp.id.with(tool), origin);
    }

    let shrink_x = rect.width() * (1.0 - stag_scale) * 0.5 + 2.6 * pr;
    let shrink_y = rect.height() * (1.0 - stag_scale) * 0.5 + 2.0 * pr;
    let draw_rect = rect
        .shrink2(vec2(shrink_x, shrink_y))
        .translate(vec2(0.0, stag_y - 3.2 * hv + 1.2 * pr));

    let painter = ui.painter();
    let bg = crate::motion::lerp_color(p.surface, p.surface_elev, hv).gamma_multiply(stag_alpha);
    let border = crate::motion::lerp_color(p.line, p.coral.gamma_multiply(0.85), hv).gamma_multiply(stag_alpha);
    if hv > 0.02 {
        painter.rect_filled(
            draw_rect.expand(2.5 * hv),
            CornerRadius::same(R_MD + 2),
            p.coral.gamma_multiply(0.14 * hv * stag_alpha),
        );
    }
    painter.rect(draw_rect, CornerRadius::same(R_MD), bg, Stroke::new(1.0 + 0.4 * hv, border), StrokeKind::Inside);
    crate::motion::paint_hover_sheen(painter, draw_rect, R_MD, hv, ctx.pointer_latest_pos());
    crate::motion::paint_ripple(&ctx, painter, resp.id.with(tool), draw_rect, p.coral, reduced);

    // Circular icon medallion with soft breathing glow on hover
    let icon_c = pos2(draw_rect.center().x, draw_rect.top() + 34.0);
    let med_r = 20.0 + 1.5 * hv - 1.0 * pr;
    painter.circle_filled(icon_c, med_r, p.coral.gamma_multiply((0.16 + 0.14 * hv) * stag_alpha));
    painter.circle_stroke(icon_c, med_r, Stroke::new(1.0 + 0.4 * hv, p.coral.gamma_multiply((0.45 + 0.35 * hv) * stag_alpha)));
    draw_founder_icon(painter, icon_c, tool, p.coral_ink.gamma_multiply(stag_alpha));

    // Live pulsing badge dot/count on top-right
    if let Some(b) = badge {
        let pulse = crate::motion::pulse_phase(&ctx, 1.8, reduced);
        let br = Rect::from_center_size(pos2(draw_rect.right() - 18.0, draw_rect.top() + 15.0), vec2(24.0, 18.0));
        if !reduced {
            painter.rect_filled(
                br.expand(1.5 + pulse * 3.0),
                CornerRadius::same(11),
                p.coral.gamma_multiply((0.35 * (1.0 - pulse)) * stag_alpha),
            );
        }
        painter.rect(br, CornerRadius::same(9), p.coral.gamma_multiply(stag_alpha), Stroke::NONE, StrokeKind::Inside);
        painter.text(br.center(), egui::Align2::CENTER_CENTER, b, crate::theme::bold_font(10.5), egui::Color32::WHITE.gamma_multiply(stag_alpha));
    }

    // Crisp wrapped label below icon
    let label_rect = Rect::from_min_max(pos2(draw_rect.left() + 6.0, draw_rect.top() + 58.0), pos2(draw_rect.right() - 6.0, draw_rect.bottom() - 6.0));
    let galley = painter.layout(
        tool.label().to_owned(),
        crate::theme::bold_font(12.2),
        p.ink.gamma_multiply(stag_alpha),
        label_rect.width(),
    );
    let tx = draw_rect.center().x - galley.size().x * 0.5;
    let ty = label_rect.center().y - galley.size().y * 0.5;
    painter.galley(pos2(tx, ty), galley, p.ink.gamma_multiply(stag_alpha));
    resp
}

fn draw_founder_icon(pt: &egui::Painter, c: egui::Pos2, tool: FounderTool, col: egui::Color32) {
    let s = Stroke::new(1.7, col);
    match tool {
        FounderTool::Overview => {
            for (dx, dy) in [(-4.8, -4.8), (4.8, -4.8), (-4.8, 4.8), (4.8, 4.8)] {
                pt.rect_stroke(Rect::from_center_size(pos2(c.x + dx, c.y + dy), vec2(6.5, 6.5)), CornerRadius::same(2), s, StrokeKind::Inside);
            }
        }
        FounderTool::RoleViews => {
            pt.circle_stroke(c, 3.2, s);
            pt.circle_stroke(c, 7.2, Stroke::new(1.3, col));
        }
        FounderTool::Approvals | FounderTool::SopTasks | FounderTool::OutletAudits | FounderTool::OnboardingRecords => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(13.0, 14.0)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 3.5, c.y), pos2(c.x - 1.0, c.y + 2.8)], s);
            pt.line_segment([pos2(c.x - 1.0, c.y + 2.8), pos2(c.x + 3.8, c.y - 2.8)], s);
        }
        FounderTool::CashCounter | FounderTool::Royalties | FounderTool::PayrollSummary => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(16.0, 10.5)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.circle_stroke(c, 2.4, s);
        }
        FounderTool::DailySheets | FounderTool::Agreements => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(12.5, 15.0)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 3.5, c.y - 3.0), pos2(c.x + 3.5, c.y - 3.0)], s);
            pt.line_segment([pos2(c.x - 3.5, c.y + 1.0), pos2(c.x + 3.5, c.y + 1.0)], s);
        }
        FounderTool::DailyOpsR2 | FounderTool::BackupsR2 => {
            pt.circle_stroke(c, 6.5, s);
            pt.line_segment([pos2(c.x, c.y - 4.0), pos2(c.x, c.y + 4.0)], s);
            pt.line_segment([pos2(c.x - 3.0, c.y + 1.0), pos2(c.x, c.y + 4.0)], s);
            pt.line_segment([pos2(c.x + 3.0, c.y + 1.0), pos2(c.x, c.y + 4.0)], s);
        }
        FounderTool::MenuStock => {
            for dy in [-4.5, 0.0, 4.5] {
                pt.line_segment([pos2(c.x - 6.5, c.y + dy), pos2(c.x + 6.5, c.y + dy)], s);
            }
        }
        FounderTool::StaffAttendance | FounderTool::AuditLog => {
            pt.circle_stroke(c, 7.0, s);
            pt.line_segment([c, pos2(c.x, c.y - 4.2)], s);
            pt.line_segment([c, pos2(c.x + 3.8, c.y + 1.5)], s);
        }
        FounderTool::FinancePnl => {
            pt.line_segment([pos2(c.x - 6.5, c.y + 4.5), pos2(c.x - 1.5, c.y)], s);
            pt.line_segment([pos2(c.x - 1.5, c.y), pos2(c.x + 2.0, c.y + 2.5)], s);
            pt.line_segment([pos2(c.x + 2.0, c.y + 2.5), pos2(c.x + 6.5, c.y - 4.5)], s);
        }
        FounderTool::SalesReport => {
            pt.rect_filled(Rect::from_min_max(pos2(c.x - 6.5, c.y + 1.0), pos2(c.x - 3.0, c.y + 6.5)), CornerRadius::same(1), col);
            pt.rect_filled(Rect::from_min_max(pos2(c.x - 1.8, c.y - 3.5), pos2(c.x + 1.8, c.y + 6.5)), CornerRadius::same(1), col);
            pt.rect_filled(Rect::from_min_max(pos2(c.x + 3.0, c.y - 6.5), pos2(c.x + 6.5, c.y + 6.5)), CornerRadius::same(1), col);
        }
        FounderTool::StaffRoles | FounderTool::StaffAccounts | FounderTool::StaffRequests | FounderTool::HrPayrollRuns | FounderTool::MyProfile => {
            pt.circle_stroke(pos2(c.x, c.y - 3.5), 3.3, s);
            pt.line_segment([pos2(c.x - 6.0, c.y + 6.0), pos2(c.x + 6.0, c.y + 6.0)], s);
            pt.line_segment([pos2(c.x - 6.0, c.y + 6.0), pos2(c.x - 3.2, c.y + 1.8)], s);
            pt.line_segment([pos2(c.x + 6.0, c.y + 6.0), pos2(c.x + 3.2, c.y + 1.8)], s);
        }
        FounderTool::Outlets => {
            pt.rect_stroke(Rect::from_center_size(pos2(c.x, c.y + 2.5), vec2(12.0, 9.0)), CornerRadius::same(1), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 7.5, c.y - 1.5), pos2(c.x, c.y - 7.0)], s);
            pt.line_segment([pos2(c.x, c.y - 7.0), pos2(c.x + 7.5, c.y - 1.5)], s);
        }
        FounderTool::ControlCenter => {
            pt.circle_stroke(c, 4.0, s);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                pt.line_segment([pos2(c.x + a.cos() * 5.6, c.y + a.sin() * 5.6), pos2(c.x + a.cos() * 7.6, c.y + a.sin() * 7.6)], Stroke::new(1.5, col));
            }
        }
        FounderTool::ReceiptBranding => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(13.0, 14.0)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.circle_filled(pos2(c.x, c.y - 2.0), 2.5, col);
            pt.line_segment([pos2(c.x - 3.5, c.y + 3.5), pos2(c.x + 3.5, c.y + 3.5)], s);
        }
        FounderTool::Devices => {
            pt.rect_stroke(Rect::from_center_size(pos2(c.x - 1.5, c.y - 1.0), vec2(11.5, 8.5)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.rect_stroke(Rect::from_center_size(pos2(c.x + 5.5, c.y + 2.5), vec2(4.5, 8.0)), CornerRadius::same(1), s, StrokeKind::Inside);
        }
    }
}

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    match state.founder_hub.active_tool {
        // Shared existing rich views
        FounderTool::Overview => crate::views::dashboard::render(ui, state, p),
        FounderTool::Approvals => {
            state.ops_tab = 0;
            crate::views::ops::render(ui, state, p);
        }
        FounderTool::CashCounter => crate::views::cashbook::render(ui, state, p),
        FounderTool::MenuStock => {
            ui.horizontal_wrapped(|ui| {
                if btn_secondary(ui, "Menu Catalog", p, 30.0).clicked() { state.inventory_tab = 0; }
                if btn_secondary(ui, "Inventory & Stock", p, 30.0).clicked() { state.inventory_tab = 1; }
            });
            ui.add_space(6.0);
            if state.inventory_tab == 0 {
                crate::views::catalog::render(ui, state, p);
            } else {
                crate::views::inventory::render(ui, state, p);
            }
        }
        FounderTool::SopTasks => {
            state.ops_tab = 1;
            crate::views::ops::render(ui, state, p);
        }
        FounderTool::StaffAttendance => {
            state.hr_tab = 1;
            crate::views::hr::render(ui, state, p);
        }
        FounderTool::FinancePnl => crate::views::finance::render(ui, state, p),
        FounderTool::SalesReport => {
            state.report_tab = 0;
            crate::views::reports::render(ui, state, p);
        }
        FounderTool::Royalties => crate::views::franchise::render(ui, state, p),
        FounderTool::PayrollSummary | FounderTool::HrPayrollRuns => {
            state.hr_tab = 2;
            crate::views::hr::render(ui, state, p);
        }
        FounderTool::StaffRoles => {
            state.hr_tab = 0;
            crate::views::hr::render(ui, state, p);
        }

        // Dedicated Founder screens mapped to `/v1/founder/*` backends
        FounderTool::RoleViews => render_role_views(ui, state, p),
        FounderTool::DailySheets => render_daily_sheets(ui, state, p),
        FounderTool::DailyOpsR2 => render_daily_ops_r2(ui, state, p),
        FounderTool::OutletAudits => render_outlet_audits(ui, state, p),
        FounderTool::Agreements => render_agreements(ui, state, p),
        FounderTool::Outlets => render_outlets(ui, state, p),
        FounderTool::StaffAccounts => render_staff_accounts(ui, state, p),
        FounderTool::StaffRequests => render_staff_requests(ui, state, p),
        FounderTool::ControlCenter => render_control_center(ui, state, p),
        FounderTool::ReceiptBranding => render_receipt_branding(ui, state, p),
        FounderTool::AuditLog => render_audit_log(ui, state, p),
        FounderTool::BackupsR2 => render_backups_r2(ui, state, p),
        FounderTool::Devices => render_devices(ui, state, p),
        FounderTool::MyProfile => render_my_profile(ui, state, p),
        FounderTool::OnboardingRecords => render_onboarding_records(ui, state, p),
    }
}

fn row_box(ui: &mut Ui, p: &Palette, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(body);
        });
    ui.add_space(6.0);
}

fn render_role_views(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Role views", "GET /v1/founder/role-views — preview workspace permissions for all 10 roles.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        for r in Role::ALL {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} ({})", r.label(), r.short_badge())).strong().color(p.ink));
                    ui.label(RichText::new(format!("Global: {} · 2FA: {} · Cash Approve: {}", r.is_global_access(), r.requires_2fa(), r.can_approve_cash())).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if btn_secondary(ui, "Preview", p, 28.0).clicked() {
                        state.switch_role(r);
                        state.founder_hub.show_founder_sidebar = false;
                        state.push_toast(ToastKind::Info, format!("Previewing as {}", r.label()));
                    }
                    if r.is_global_access() { pill(ui, "GLOBAL", PillTone::Ok, p); }
                });
            });
        }
    });
}

fn render_daily_sheets(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Daily sheets", "GET/POST /v1/founder/daily-sheets — opening, sales, closing cash & lock.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Gross Sales:").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.founder_hub.draft_sheet_sales).desired_width(120.0));
            if btn_primary(ui, "+ Create Daily Sheet", p, 32.0).clicked() {
                let sales = state.founder_hub.draft_sheet_sales.parse::<f64>().unwrap_or(0.0).max(0.0);
                let n = state.founder_hub.daily_sheets.len() + 1;
                state.founder_hub.daily_sheets.insert(0, DailySheetDraft {
                    id: format!("DS-{n:03}"),
                    outlet_id: state.selected_outlet_id.clone(),
                    date: "2026-12-31".into(),
                    opening_cash: 2500.0,
                    gross_sales: sales,
                    closing_cash: 2500.0 + sales,
                    wastage: 0.0,
                    staff_present: 5,
                    status: "draft".into(),
                });
                state.push_toast(ToastKind::Success, "Created daily sheet draft");
            }
        });
        ui.add_space(8.0);
        for s in &mut state.founder_hub.daily_sheets {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} ({})", s.id, s.date, s.outlet_id)).strong().color(p.ink));
                    ui.label(RichText::new(format!("Open {} · Sales {} · Close {} · Staff {}", format_money(s.opening_cash, &state.settings), format_money(s.gross_sales, &state.settings), format_money(s.closing_cash, &state.settings), s.staff_present)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let tone = if s.status == "locked" { PillTone::Bad } else if s.status == "submitted" { PillTone::Ok } else { PillTone::Warn };
                    pill(ui, &s.status.to_uppercase(), tone, p);
                    if s.status == "draft" && btn_secondary(ui, "Submit", p, 26.0).clicked() { s.status = "submitted".into(); }
                    if s.status == "submitted" && btn_danger(ui, "Lock", p, 26.0).clicked() { s.status = "locked".into(); }
                });
            });
        }
    });
}

fn render_daily_ops_r2(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Daily ops & R2", "POST /v1/founder/daily-ops & /v1/founder/r2-objects — shift checklists & R2 object staging.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("Bucket: {}", state.founder_hub.r2_bucket)).font(egui::FontId::monospace(12.0)).color(p.coral_ink));
            if btn_primary(ui, "+ Stage Checklist to R2", p, 32.0).clicked() {
                let n = state.founder_hub.r2_objects.len() + 1;
                state.founder_hub.r2_objects.insert(0, R2ObjectDraft {
                    id: format!("R2-{n:03}"),
                    key: format!("daily-ops/2026-12-31/shift-{n}.json"),
                    category: "daily_ops".into(),
                    status: "local_staged".into(),
                });
                state.push_toast(ToastKind::Success, "Staged daily ops object in R2 registry");
            }
        });
        ui.add_space(8.0);
        for o in &state.founder_hub.r2_objects {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(&o.key).font(egui::FontId::monospace(12.0)).strong().color(p.ink));
                    ui.label(RichText::new(format!("{} · Category: {}", o.id, o.category)).size(12.2).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, &o.status, PillTone::Info, p);
                });
            });
        }
    });
}

fn render_outlet_audits(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Outlet audits", "GET/POST/PATCH /v1/founder/outlet-audits — hygiene, safety, cash & SOP scoring.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.founder_hub.draft_audit_findings).hint_text("Audit findings...").desired_width(240.0));
            if btn_primary(ui, "+ Record Audit", p, 32.0).clicked() {
                let n = state.founder_hub.outlet_audits.len() + 1;
                let findings = if state.founder_hub.draft_audit_findings.trim().is_empty() {
                    "Routine inspection completed.".into()
                } else {
                    state.founder_hub.draft_audit_findings.trim().to_owned()
                };
                state.founder_hub.outlet_audits.insert(0, OutletAuditDraft {
                    id: format!("AUD-{n:03}"),
                    outlet_id: state.selected_outlet_id.clone(),
                    date: "2026-12-31".into(),
                    total_score: 90,
                    findings,
                    status: "open".into(),
                });
                state.founder_hub.draft_audit_findings.clear();
                state.push_toast(ToastKind::Success, "Recorded outlet audit");
            }
        });
        ui.add_space(8.0);
        for a in &mut state.founder_hub.outlet_audits {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} · Score {}/100", a.id, a.date, a.total_score)).strong().color(p.ink));
                    ui.label(RichText::new(&a.findings).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, &a.status.to_uppercase(), if a.status == "closed" { PillTone::Ok } else { PillTone::Warn }, p);
                    if a.status != "closed" && btn_secondary(ui, "Close", p, 26.0).clicked() { a.status = "closed".into(); }
                });
            });
        }
    });
}

fn render_agreements(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Agreements", "GET/POST/PATCH/DELETE /v1/founder/agreements — leases, franchise, vendor & NDA contracts.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.founder_hub.draft_agreement_party).hint_text("Counterparty name...").desired_width(220.0));
            if btn_primary(ui, "+ Add Agreement", p, 32.0).clicked() && !state.founder_hub.draft_agreement_party.trim().is_empty() {
                let n = state.founder_hub.agreements.len() + 1;
                let party = state.founder_hub.draft_agreement_party.trim().to_owned();
                state.founder_hub.agreements.insert(0, AgreementDraft {
                    id: format!("AGR-{n:03}"),
                    outlet_id: state.selected_outlet_id.clone(),
                    kind: "vendor".into(),
                    party_name: party,
                    end_date: "2027-12-31".into(),
                    status: "active".into(),
                });
                state.founder_hub.draft_agreement_party.clear();
            }
        });
        ui.add_space(8.0);
        for g in &state.founder_hub.agreements {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} ({})", g.party_name, g.kind.to_uppercase(), g.id)).strong().color(p.ink));
                    ui.label(RichText::new(format!("Outlet {} · Valid until {}", g.outlet_id, g.end_date)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, &g.status.to_uppercase(), if g.status == "active" { PillTone::Ok } else { PillTone::Warn }, p);
                });
            });
        }
    });
}

fn render_outlets(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Outlets", "GET/POST/PATCH /v1/outlets — branch directory, geofence & hours.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        let outlets = state.outlets.clone();
        for o in &outlets {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {}", o.code, o.name)).strong().color(p.ink));
                    ui.label(RichText::new(format!("{} · Geofence {:.0} m · Open {}–{} IST", o.city, o.geofence_radius_m, o.open_hhmm, o.close_hhmm)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, if state.selected_outlet_id == o.id { "ACTIVE" } else { "ONLINE" }, PillTone::Ok, p);
                    if btn_secondary(ui, "Select", p, 26.0).clicked() { state.select_outlet(o.id.clone()); }
                });
            });
        }
    });
}

fn render_staff_accounts(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Staff Accounts", "GET/POST/PATCH /v1/founder/staff-accounts — PIN reset, disable & session revoke (hashes redacted).", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        for e in &mut state.employees {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} ({})", e.emp_code, e.name, e.role.label())).strong().color(p.ink));
                    ui.label(RichText::new(format!("{} · Outlet {}", e.email, e.outlet_id)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, if e.active { "ACTIVE" } else { "DISABLED" }, if e.active { PillTone::Ok } else { PillTone::Bad }, p);
                    if btn_secondary(ui, if e.active { "Disable" } else { "Enable" }, p, 26.0).clicked() { e.active = !e.active; }
                });
            });
        }
    });
}

fn render_staff_requests(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Staff Requests", "GET/POST /v1/founder/staff-requests — unified leave, device, shift & onboarding requests.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        for a in &mut state.approvals {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {}", a.reference, a.summary)).strong().color(p.ink));
                    ui.label(RichText::new(format!("By {} · {}", a.requested_by, a.time)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, a.status.label(), if a.status == ApprovalStatus::Approved { PillTone::Ok } else { PillTone::Warn }, p);
                    if a.status == ApprovalStatus::Pending {
                        if btn_danger(ui, "Reject", p, 26.0).clicked() { a.status = ApprovalStatus::Rejected; }
                        if btn_primary(ui, "Approve", p, 26.0).clicked() { a.status = ApprovalStatus::Approved; }
                    }
                });
            });
        }
    });
}

fn render_control_center(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Control center", "GET/PATCH /v1/founder/control-center — global switches, R2 bucket & force-logout-all.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.checkbox(&mut state.founder_hub.maintenance_mode, "Maintenance Mode (blocks non-admin writes)");
        ui.checkbox(&mut state.founder_hub.emergency_lock_sales, "Emergency Sales Lock");
        ui.checkbox(&mut state.founder_hub.auto_nightly_backup, "Auto Nightly Encrypted Backup");
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("R2 Bucket:").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.founder_hub.r2_bucket).desired_width(220.0));
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if btn_primary(ui, "Save Control Center", p, 32.0).clicked() {
                state.push_toast(ToastKind::Success, "Control center preferences updated");
            }
            if btn_secondary(ui, "Setup & Select Tools", p, 32.0).clicked() {
                state.open_onboarding_wizard();
                state.onboarding_step = 2;
            }
            if btn_danger(ui, "Force Logout All Devices", p, 32.0).clicked() {
                state.push_toast(ToastKind::Warning, "Queued POST /v1/founder/control-center/force-logout-all");
            }
        });
    });
    #[cfg(not(target_os = "android"))]
    {
        ui.add_space(10.0);
        crate::views::comms::render_openwa_accounts_card(ui, state, p);
    }
    ui.add_space(10.0);
    crate::views::micro_llm_ui::render_card(ui, state, p);
}

fn render_receipt_branding(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Receipt branding", "GET/PATCH /v1/founder/receipt-branding — header, footer, logo, GSTIN, FSSAI & UPI QR.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("App Name:").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.settings.app_name).desired_width(300.0));
        ui.label(RichText::new("Receipt Header:").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.founder_hub.receipt_header).desired_width(300.0));
        ui.label(RichText::new("Receipt Footer:").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.founder_hub.receipt_footer).desired_width(360.0));
        ui.add_space(6.0);
        ui.checkbox(&mut state.founder_hub.show_logo_on_receipt, "Print Logo");
        ui.checkbox(&mut state.founder_hub.show_gstin_on_receipt, "Show GSTIN");
        ui.checkbox(&mut state.founder_hub.show_fssai_on_receipt, "Show FSSAI");
        ui.checkbox(&mut state.founder_hub.show_upi_qr_on_receipt, "Show UPI Pay-at-Outlet QR");
        ui.add_space(6.0);
        if btn_primary(ui, "Save Receipt Branding", p, 32.0).clicked() {
            state.push_toast(ToastKind::Success, "Receipt branding saved");
        }
    });
}

fn render_audit_log(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Audit log", "GET /v1/audit/logs & /verify — immutable hash-chained activity ledger.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        for log in &state.audit_logs {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} → {}", log.action, log.actor, log.target)).strong().color(p.ink));
                    ui.label(RichText::new(format!("{} · {} · {}", log.time, log.outlet_id, log.detail)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, &log.role, PillTone::Neutral, p);
                });
            });
        }
    });
}

fn render_backups_r2(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Backups & R2", "GET /v1/founder/backups/r2-status & POST /r2-stage — encrypted snapshots & R2 sync.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            if btn_primary(ui, "Export Snapshot", p, 32.0).clicked() { state.create_backup_snapshot(); }
            if btn_secondary(ui, "Stage to R2 Bucket", p, 32.0).clicked() {
                let n = state.founder_hub.r2_objects.len() + 1;
                state.founder_hub.r2_objects.insert(0, R2ObjectDraft {
                    id: format!("R2-BKP-{n:03}"),
                    key: format!("backups/snapshot-{n}.enc.json"),
                    category: "backup".into(),
                    status: "local_staged".into(),
                });
                state.push_toast(ToastKind::Success, "Backup manifest staged for R2");
            }
        });
        ui.add_space(8.0);
        for b in &state.backups {
            row_box(ui, p, |ui| {
                ui.label(RichText::new(format!("{} · {} ({})", b.name, b.size, b.created_at)).font(egui::FontId::monospace(12.0)).color(p.ink));
            });
        }
    });
}

fn render_devices(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Devices", "GET /v1/founder/devices — enrolled POS & attendance devices, trust & revoke.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        row_box(ui, p, |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Counter Primary Terminal (macOS / arm64)").strong().color(p.ink));
                ui.label(RichText::new(format!("Outlet {} · Last seen: Live", state.selected_outlet_id)).size(12.5).color(p.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                pill(ui, "TRUSTED", PillTone::Ok, p);
            });
        });
        row_box(ui, p, |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Attendance Mobile (Android / arm64-v8a)").strong().color(p.ink));
                ui.label(RichText::new("Bound 1-phone attendance QR & face vault").size(12.5).color(p.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                pill(ui, "BOUND", PillTone::Info, p);
            });
        });
    });
}

fn render_my_profile(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "My Profile", "GET/PATCH /v1/founder/profile & /change-pin — personal account & security.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Display Name").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.user_name).desired_width(280.0));
        ui.label(RichText::new("Email").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.user_email).desired_width(280.0));
        ui.label(RichText::new("Phone").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.founder_hub.profile_phone).desired_width(220.0));
        ui.add_space(8.0);
        if btn_primary(ui, "Save Profile", p, 32.0).clicked() {
            state.push_toast(ToastKind::Success, "Profile updated");
        }
        ui.add_space(8.0);
        ui.label(RichText::new(format!("Help & Report: {}", bhojantra_core::brand::SUPPORT_EMAIL)).size(12.5).color(p.coral_ink));
    });
}

fn render_onboarding_records(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(ui, "Onboarding Records", "GET/POST/PATCH/decide /v1/founder/onboarding-records — masked KYC & approval.", p);
    ui.add_space(8.0);
    glass_card(ui, p, |ui| {
        for ob in &mut state.onboarding_drafts {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} ({})", ob.emp_code, ob.full_name, ob.phone)).strong().color(p.ink));
                    ui.label(RichText::new(format!("ID {} ••••{} · Bank {} ••••{}", ob.id_type, ob.id_last4, ob.bank_name, ob.bank_last4)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, ob.status.label(), if ob.status == ApprovalStatus::Approved { PillTone::Ok } else { PillTone::Warn }, p);
                    if ob.status == ApprovalStatus::Pending {
                        if btn_danger(ui, "Reject", p, 26.0).clicked() { ob.status = ApprovalStatus::Rejected; }
                        if btn_primary(ui, "Approve", p, 26.0).clicked() { ob.status = ApprovalStatus::Approved; }
                    }
                });
            });
        }
    });
}
