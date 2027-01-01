//! First-time-only Liquid Glass guided tutorial for the WhatsApp / OpenWA section.
//! Auto-opens exactly once (`prefs.whatsapp_tutorial_seen == false`), persists completion
//! to `desktop_shell.json`, and never interrupts subsequent visits unless reopened manually.

use crate::shell::glass::{paint_liquid_glass, GlassBackdrop};
use crate::shell::icons::IconCache;
use crate::shell::ShellColors;
use crate::theme::bold_font;
use egui::{
    pos2, vec2, Align, Align2, Area, Color32, Context, CornerRadius, FontId, Id, Margin, Order,
    Rect, RichText, Sense, Stroke, StrokeKind,
};

struct TutorialStep {
    badge: &'static str,
    title: &'static str,
    body: &'static str,
    tip: &'static str,
}

const STEPS: [TutorialStep; 4] = [
    TutorialStep {
        badge: "STEP 1 OF 4",
        title: "OpenWA Runs Privately on Your Mac",
        body: "No Docker, Node.js, or terminal needed. OpenWA starts locally on 127.0.0.1 using SQLite and Baileys, and all sessions stay inside your private Application Support folder.",
        tip: "Update checks are disabled automatically (UPDATE_CHECK_ENABLED=false) so nothing interrupts billing mid-shift.",
    },
    TutorialStep {
        badge: "STEP 2 OF 4",
        title: "Link Your WhatsApp Number",
        body: "Click \"Login with QR Code\" (or \"Open Full OpenWA UI\") inside the WhatsApp window. On your phone, open WhatsApp -> Linked Devices -> Link a Device and scan the QR.",
        tip: "Once paired, your session reconnects automatically whenever BHOJANTRA starts.",
    },
    TutorialStep {
        badge: "STEP 3 OF 4",
        title: "Auto-Bills & Guest Order Bot",
        body: "Every bill generated in POS (with +91 mobile number) can share automatically on WhatsApp. Guests can also browse your Menu QR and place orders directly via WhatsApp.",
        tip: "Use the \"Setup Guide\" sidebar tab only if you run an external Docker server instead of the built-in engine.",
    },
    TutorialStep {
        badge: "STEP 4 OF 4",
        title: "Stays Active in the Menu Bar",
        body: "Closing the WhatsApp window keeps OpenWA running quietly in the background. Watch the live status dot next to \"CWC WA\" in the top-right menu bar anytime.",
        tip: "This guide will not pop up again. Reopen it anytime from the \"Guide\" button inside WhatsApp.",
    },
];

pub enum TutorialAction {
    None,
    Dismissed,
    FinishedStartOpenWa,
}

/// Renders the centred Liquid Glass WhatsApp / OpenWA onboarding walkthrough.
pub fn render(
    ctx: &Context,
    screen: Rect,
    step: &mut usize,
    icons: &IconCache,
    colors: &ShellColors,
    backdrop: Option<GlassBackdrop<'_>>,
    solidity: f32,
) -> TutorialAction {
    let idx = (*step).min(STEPS.len() - 1);
    let info = &STEPS[idx];
    let is_dark = colors.is_dark;
    let is_last = idx + 1 == STEPS.len();
    let mut action = TutorialAction::None;

    let ink = if is_dark { Color32::from_rgb(248, 248, 252) } else { colors.ink };
    let muted = if is_dark {
        Color32::from_rgba_unmultiplied(208, 212, 222, 225)
    } else {
        Color32::from_rgba_unmultiplied(36, 28, 22, 238)
    };
    let accent = Color32::from_rgb(0x14, 0x92, 0x4A);

    // Light scrim keeps wallpaper glowing softly behind the Liquid Glass card.
    Area::new(Id::unique("wa_tutorial_scrim"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let _ = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(if is_dark { 96 } else { 64 }));
        });

    let card_w = 560.0f32.min(screen.width() - 48.0);
    let card_h = 372.0f32;
    let card_rect = Rect::from_center_size(screen.center(), vec2(card_w, card_h));

    Area::new(Id::unique("wa_tutorial_card"))
        .fixed_pos(card_rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            paint_liquid_glass(ui.painter(), card_rect, 28.0, is_dark, solidity.max(0.55), backdrop, 1.0);

            let inner = card_rect.shrink2(vec2(28.0, 24.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                // Top header: icon + step badge + Skip button
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                    if let Some(tex) = icons.get_themed("whatsapp", is_dark) {
                        ui.painter().image(
                            tex.id(),
                            ir,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(info.badge).font(bold_font(11.5)).color(accent));
                        ui.label(RichText::new("WhatsApp & OpenWA Quick Guide").size(12.8).color(muted));
                    });
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let g = ui.painter().layout_no_wrap("Skip".to_owned(), bold_font(12.5), muted);
                        let (sr, sresp) = ui.allocate_exact_size(vec2(g.size().x + 24.0, 30.0), Sense::click());
                        if sresp.hovered() {
                            ui.painter().rect_filled(sr, CornerRadius::same(15), Color32::from_white_alpha(28));
                        }
                        ui.painter().galley(pos2(sr.center().x - g.size().x * 0.5, sr.center().y - g.size().y * 0.5), g, muted);
                        if sresp.clicked() {
                            action = TutorialAction::Dismissed;
                        }
                    });
                });

                ui.add_space(22.0);
                ui.label(RichText::new(info.title).font(bold_font(22.0)).color(ink));
                ui.add_space(10.0);
                ui.label(RichText::new(info.body).size(14.0).color(ink.gamma_multiply(0.92)));
                ui.add_space(16.0);

                // Subtle tip pill box
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(20, 146, 74, if is_dark { 36 } else { 24 }))
                    .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 146, 74, 88)))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(14, 11))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new(info.tip).font(FontId::proportional(12.6)).color(ink));
                    });

                // Spacer pushing progress dots + buttons cleanly to bottom edge
                let rem = (inner.bottom() - ui.cursor().top() - 48.0).max(16.0);
                ui.add_space(rem);

                ui.horizontal(|ui| {
                    // Progress dots
                    for i in 0..STEPS.len() {
                        let active = i == idx;
                        let w = if active { 22.0 } else { 7.0 };
                        let (dr, _) = ui.allocate_exact_size(vec2(w, 7.0), Sense::hover());
                        ui.painter().rect_filled(
                            dr,
                            CornerRadius::same(4),
                            if active { accent } else { Color32::from_white_alpha(if is_dark { 64 } else { 80 }) },
                        );
                        ui.add_space(5.0);
                    }

                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let primary_lbl = if is_last { "Done & Open OpenWA" } else { "Next" };
                        let pg = ui.painter().layout_no_wrap(primary_lbl.to_owned(), bold_font(13.2), Color32::WHITE);
                        let (pr, presp) = ui.allocate_exact_size(vec2(pg.size().x + 34.0, 38.0), Sense::click());
                        let pbg = if presp.hovered() { Color32::from_rgb(0x19, 0xA8, 0x56) } else { accent };
                        ui.painter().rect_filled(pr, CornerRadius::same(19), pbg);
                        ui.painter().galley(pos2(pr.center().x - pg.size().x * 0.5, pr.center().y - pg.size().y * 0.5), pg, Color32::WHITE);
                        if presp.clicked() {
                            if is_last {
                                action = TutorialAction::FinishedStartOpenWa;
                            } else {
                                *step = (idx + 1).min(STEPS.len() - 1);
                            }
                        }

                        if idx > 0 {
                            ui.add_space(10.0);
                            let bg_btn = if is_dark { Color32::from_white_alpha(28) } else { Color32::from_black_alpha(18) };
                            let rim = if is_dark { Color32::from_white_alpha(64) } else { Color32::from_black_alpha(32) };
                            let bg_txt = ui.painter().layout_no_wrap("Back".to_owned(), bold_font(13.0), ink);
                            let (br, bresp) = ui.allocate_exact_size(vec2(bg_txt.size().x + 28.0, 38.0), Sense::click());
                            ui.painter().rect(br, CornerRadius::same(19), bg_btn, Stroke::new(1.0, rim), StrokeKind::Inside);
                            ui.painter().galley(pos2(br.center().x - bg_txt.size().x * 0.5, br.center().y - bg_txt.size().y * 0.5), bg_txt, ink);
                            if bresp.clicked() {
                                *step = idx.saturating_sub(1);
                            }
                        }
                    });
                });

                let _ = Align2::CENTER_CENTER;
            });
        });

    action
}
