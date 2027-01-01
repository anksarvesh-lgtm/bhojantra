//! Real scannable RFC 6238 (HMAC-SHA1 / Base32 / `otpauth://`) 2FA QR Setup & Rotation UI.
//! Shared identically across macOS, Windows, and Android:
//! - Mandatory during onboarding for all roles EXCEPT Waiter (`OrderTaker`) and Kitchen (`Chef`).
//! - Can be set up, verified, or changed/rotated via QR anytime from Settings or Staff Portal.

use crate::theme::{Palette, R_MD};
use crate::widgets::{btn_primary, btn_secondary, glass_card, pill, PillTone};
use bhojantra_core::qr::{encode_qr_h, QR_QUIET_MODULES};
use bhojantra_core::security::format_base32_grouped;
use bhojantra_core::{AppState, ToastKind};
use chrono::Utc;
use egui::{vec2, Color32, ColorImage, CornerRadius, Frame, Margin, RichText, Stroke, TextureHandle, TextureOptions, Ui};
use std::sync::{Mutex, OnceLock};

struct TotpQrCache {
    last_uri: String,
    tex: Option<TextureHandle>,
    code_input: String,
    last_feedback: Option<(bool, String)>,
}

fn qr_cache() -> &'static Mutex<TotpQrCache> {
    static CELL: OnceLock<Mutex<TotpQrCache>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(TotpQrCache {
            last_uri: String::new(),
            tex: None,
            code_input: String::new(),
            last_feedback: None,
        })
    })
}

fn build_qr_texture(ctx: &egui::Context, uri: &str) -> Option<TextureHandle> {
    let qr = encode_qr_h(uri.as_bytes()).ok()?;
    let total = qr.size + QR_QUIET_MODULES * 2;
    let px_scale = (240 / total).max(3);
    let side = total * px_scale;
    let mut pixels = vec![Color32::WHITE; side * side];
    let dark = Color32::BLACK;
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
    Some(ctx.load_texture("totp_2fa_qr", ci, TextureOptions::NEAREST))
}

/// Renders the reusable scannable 2FA QR card.
/// Set `show_card_frame = true` inside views using `Palette` cards, or `false` inside
/// macOS-style `inset_group` containers.
pub fn render_totp_qr_panel(ui: &mut Ui, state: &mut AppState, p: &Palette, title: &str) {
    glass_card(ui, p, |ui| {
        render_totp_qr_inner(ui, state, p, title);
    });
}

pub fn render_totp_qr_inner(ui: &mut Ui, state: &mut AppState, p: &Palette, title: &str) {
    let uri = state.totp_otpauth_uri();
    let secret_grouped = format_base32_grouped(&state.settings.totp_secret);
    let role_requires = state.active_role.requires_2fa();
    let verified = state.settings.totp_verified;
    let policy_on = state.settings.capabilities.totp_2fa_enabled;
    let now_secs = Utc::now().timestamp().max(0) as u64;
    let secs_left = 30 - (now_secs % 30);

    // Repaint once per second while this panel is open so countdown stays live.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));

    let (mut code_input, last_feedback, tex_id) = {
        let mut cache = qr_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.last_uri != uri || cache.tex.is_none() {
            cache.last_uri = uri.clone();
            cache.tex = build_qr_texture(ui.ctx(), &uri);
        }
        (
            cache.code_input.clone(),
            cache.last_feedback.clone(),
            cache.tex.as_ref().map(|t| t.id()),
        )
    };

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).size(15.5).strong().color(p.ink));
        if !role_requires {
            pill(ui, "NOT REQUIRED (WAITER / KITCHEN)", PillTone::Neutral, p);
        } else if verified {
            pill(ui, "VERIFIED & ACTIVE", PillTone::Ok, p);
        } else if policy_on {
            pill(ui, "REQUIRED · SETUP PENDING", PillTone::Warn, p);
        } else {
            pill(ui, "OPTIONAL", PillTone::Info, p);
        }
    });
    ui.add_space(4.0);
    let subtitle = if !role_requires {
        format!(
            "{} does not require 2FA. You can optionally scan with Google Authenticator, Microsoft Authenticator, Apple Passwords, Authy, 1Password, or Bitwarden — or change it anytime.",
            state.active_role.label()
        )
    } else {
        "Works with Google Authenticator, Microsoft Authenticator, Apple Passwords, Authy, 1Password, Bitwarden, Proton Pass, KeePassXC, Duo Mobile, and Aegis (RFC 6238 SHA-1 · 6 digits · 30s). Required for all roles except Waiter & Kitchen.".to_owned()
    };
    ui.label(RichText::new(subtitle).size(12.2).color(p.muted));
    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(16.0, 12.0);
        if let Some(tid) = tex_id {
            Frame::new()
                .fill(Color32::WHITE)
                .stroke(Stroke::new(1.0, p.line_strong))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.image((tid, vec2(196.0, 196.0)));
                });
        } else {
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.bad.gamma_multiply(0.5)))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.label(RichText::new("QR payload exceeded capacity").color(p.bad_ink));
                });
        }

        ui.vertical(|ui| {
            ui.set_max_width(420.0);
            ui.label(RichText::new("MANUAL SETUP KEY (BASE32)").size(11.0).strong().color(p.muted));
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(&secret_grouped)
                            .font(egui::FontId::monospace(13.0))
                            .strong()
                            .color(p.ink),
                    );
                });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if btn_secondary(ui, "Copy Key", p, 30.0).clicked() {
                    ui.ctx().copy_text(state.settings.totp_secret.clone());
                    state.push_toast(ToastKind::Success, "Copied Base32 2FA key");
                }
                if btn_secondary(ui, "Copy otpauth URI", p, 30.0).clicked() {
                    ui.ctx().copy_text(uri.clone());
                    state.push_toast(ToastKind::Success, "Copied otpauth:// URI");
                }
                if btn_secondary(ui, "Change / New QR", p, 30.0).clicked() {
                    state.rotate_totp_secret();
                    let mut cache = qr_cache().lock().unwrap_or_else(|e| e.into_inner());
                    cache.last_uri.clear();
                    cache.tex = None;
                    cache.code_input.clear();
                    cache.last_feedback = Some((true, "Generated a new QR secret — scan it and verify below.".to_owned()));
                }
            });

            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("Enter 6-digit code from your phone (refreshes in {secs_left}s):"))
                    .size(12.2)
                    .color(p.muted),
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut code_input)
                        .font(egui::FontId::monospace(18.0))
                        .hint_text("123456")
                        .desired_width(126.0)
                        .char_limit(6)
                        .margin(Margin::symmetric(10, 7)),
                );
                if edit.changed() {
                    let mut cache = qr_cache().lock().unwrap_or_else(|e| e.into_inner());
                    cache.code_input = code_input.clone();
                }
                if btn_primary(ui, if verified { "Re-verify Code" } else { "Verify & Activate 2FA" }, p, 34.0).clicked() {
                    let res = state.verify_and_activate_totp(&code_input);
                    let mut cache = qr_cache().lock().unwrap_or_else(|e| e.into_inner());
                    match res {
                        Ok(()) => {
                            cache.code_input.clear();
                            cache.last_feedback = Some((true, "2FA verified and activated — saved to this account.".to_owned()));
                        }
                        Err(err) => {
                            cache.last_feedback = Some((false, err));
                        }
                    }
                }
            });

            if let Some((ok, msg)) = last_feedback {
                ui.add_space(6.0);
                pill(ui, &msg, if ok { PillTone::Ok } else { PillTone::Bad }, p);
            }
        });
    });
}
