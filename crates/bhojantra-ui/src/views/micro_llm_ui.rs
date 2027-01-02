//! Offline Tiny-LLM (`llama2.c` v0 FP32 / v2 Q8_0) & clean-room retro formant
//! voice-callout panel shared across Android, Windows, and macOS.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, chip_tab, glass_card, pill, section_header, PillTone,
};
use bhojantra_core::{AppState, ToastKind};
#[cfg(not(target_os = "android"))]
use bhojantra_micro_llm::{scan_serial_ports, MCU_BUDGET_SPECS};
use bhojantra_micro_llm::{
    list_models_in_dir, load_embedded_default_model, resolve_safe_model_path,
    run_synthetic_self_test, synthesize_wav, GenerationRequest, ModelSummary, Tokenizer,
    Transformer, DEFAULT_MAX_MODEL_BYTES, STORIES260K_GOLDEN_OUTPUT, STORIES260K_GOLDEN_PROMPT,
    STORIES260K_GOLDEN_STEPS, VOICE_PRESETS,
};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

struct RuntimeHolder {
    model: Option<Transformer>,
    tokenizer: Option<Tokenizer>,
    summary: Option<ModelSummary>,
    last_tok_s: f64,
    last_golden: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub from_user: bool,
    pub text: String,
    pub engine: &'static str,
}

fn chat_log() -> &'static Mutex<Vec<ChatMessage>> {
    static LOG: OnceLock<Mutex<Vec<ChatMessage>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let auto_lbl = loaded_model_label();
        let intro = if let Some(ml) = auto_lbl {
            format!("Namaste! I am the Campus Wali Coffee offline assistant (Local AI loaded: {ml}). Ask me about menu & prices, sold-out items, online/pending orders, draft bills, kitchen ready tickets, today's sales, branch GPS range, or track an order (e.g. ORD-1001 or 10-digit mobile).")
        } else {
            "Namaste! I am the Campus Wali Coffee offline assistant. Ask me about menu & prices, sold-out items, online/pending orders, draft bills, kitchen ready tickets, today's sales, branch GPS range, or track an order (e.g. ORD-1001 or 10-digit mobile). Load a llama2.c .bin model below to enable on-device micro-llm generation.".to_owned()
        };
        Mutex::new(vec![ChatMessage {
            from_user: false,
            text: intro,
            engine: "Cafe Engine",
        }])
    })
}

fn chat_input_buf() -> &'static Mutex<String> {
    static INP: OnceLock<Mutex<String>> = OnceLock::new();
    INP.get_or_init(|| Mutex::new(String::new()))
}

pub fn loaded_model_label() -> Option<String> {
    runtime()
        .lock()
        .ok()
        .and_then(|g| g.summary.as_ref().map(|s| format!("{} ({})", s.source_label, s.format_label)))
}

/// Runs pure-Rust `bhojantra-micro-llm` generation if a `.bin` checkpoint is loaded.
pub fn try_generate_text(prompt: &str, steps: usize, temperature: f32) -> Result<(String, f64), String> {
    let mut guard = runtime().lock().map_err(|_| "micro-llm runtime busy".to_owned())?;
    let RuntimeHolder {
        model,
        tokenizer,
        last_tok_s,
        ..
    } = &mut *guard;
    match (model.as_mut(), tokenizer.as_ref()) {
        (Some(m), Some(t)) => {
            let res = m.generate(
                t,
                &GenerationRequest {
                    prompt: prompt.to_owned(),
                    steps: steps.clamp(8, 128),
                    temperature: temperature.clamp(0.0, 1.2),
                    top_p: 0.9,
                    seed: 1,
                },
            )?;
            *last_tok_s = res.tok_per_sec;
            Ok((res.text, res.tok_per_sec))
        }
        _ => Err("NO_MODEL_LOADED".to_owned()),
    }
}

/// Synthesizes a 22050 Hz offline PCM WAV callout via `bhojantra-micro-llm` and plays it on desktop.
pub fn play_voice_callout(text: &str, preset_idx: usize) -> Result<String, String> {
    let profile = VOICE_PRESETS.get(preset_idx).copied().unwrap_or(VOICE_PRESETS[0]);
    let audio = synthesize_wav(text, &profile);
    #[allow(unused_mut)]
    let mut summary = format!(
        "{} B · {} ms · {} Hz · {} clause(s) · RMS {:.3}\nSpoken: {}",
        audio.wav_bytes.len(),
        audio.duration_ms,
        audio.sample_rate,
        audio.clauses.len(),
        audio.rms_energy,
        audio.respelled_text
    );
    #[cfg(not(target_os = "android"))]
    {
        let out_path = std::env::temp_dir().join("bhojantra_callout.wav");
        std::fs::write(&out_path, &audio.wav_bytes).map_err(|e| format!("WAV write failed: {e}"))?;
        summary.push_str(&format!("\nSaved: {}", out_path.display()));
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("afplay").arg(&out_path).spawn();
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let p_str = out_path.display().to_string().replace('\'', "''");
            let ps = format!("(New-Object Media.SoundPlayer '{p_str}').PlaySync()");
            let _ = std::process::Command::new("powershell")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
                .creation_flags(0x0800_0000)
                .spawn();
        }
    }
    Ok(summary)
}

/// Answers a chatbot query using live `AppState` data first, then falls back to the loaded
/// on-device `micro-llm` `.bin` checkpoint if available.
pub fn answer_chat_query(state: &AppState, query: &str) -> (&'static str, String) {
    let q = query.trim();
    let low = q.to_lowercase();
    let sym = &state.settings.currency_symbol;

    if low.contains("menu") || low.contains("price") || low.contains("item") {
        let mut lines = Vec::new();
        for pr in &state.products {
            if low.contains("sold out") || low.contains("out of stock") || low.contains("unavailable") {
                if !pr.available {
                    lines.push(format!("- {} ({sym}{:.2}) [SOLD OUT]", pr.name, pr.price));
                }
            } else {
                let st = if pr.available { "Available" } else { "SOLD OUT" };
                lines.push(format!("- {} · {sym}{:.2} [{st}]", pr.name, pr.price));
            }
        }
        if lines.is_empty() {
            return ("Live Menu", "All menu items are currently available!".to_owned());
        }
        return ("Live Menu", format!("Menu Status ({} shown):\n{}", lines.len(), lines.join("\n")));
    }

    if low.contains("sold out") || low.contains("unavailable") || low.contains("out of stock") {
        let off: Vec<String> = state.products.iter().filter(|p| !p.available).map(|p| p.name.clone()).collect();
        return if off.is_empty() {
            ("Live Menu", "Zero items are sold out right now — full menu is live on POS, QR & WhatsApp.".to_owned())
        } else {
            ("Live Menu", format!("Sold Out ({}): {}", off.len(), off.join(", ")))
        };
    }

    if low.contains("online") || low.contains("pending") || low.contains("accept") {
        let all = state.online_orders();
        let pend = state.unaccepted_online_orders_count();
        let paid_undel = all.iter().filter(|o| !o.voided && o.paid && o.stage != bhojantra_core::KdsStage::Completed).count();
        let del = all.iter().filter(|o| !o.voided && o.paid && o.stage == bhojantra_core::KdsStage::Completed).count();
        return (
            "Live Online Orders",
            format!("Online Orders (QR & WhatsApp): {} total · {} waiting accept · {} paid awaiting delivery · {} delivered.", all.len(), pend, paid_undel, del),
        );
    }

    if low.contains("draft") || low.contains("unpaid") {
        let open_n = state.orders.iter().filter(|o| !o.paid && !o.voided).count();
        let draft_tot: f64 = state.draft_bills.iter().map(|d| d.total_amount).sum();
        return (
            "Live Drafts",
            format!("Saved Drafts: {} ({sym}{draft_tot:.2}) · Unpaid open orders: {open_n}. Remember: payment is required before any order can be delivered.", state.draft_bills.len()),
        );
    }

    if low.contains("kitchen") || low.contains("kds") || low.contains("ready") || low.contains("prepar") {
        let prep = state.orders.iter().filter(|o| !o.voided && o.stage == bhojantra_core::KdsStage::Preparing).count();
        let ready = state.orders.iter().filter(|o| !o.voided && o.stage == bhojantra_core::KdsStage::Ready).count();
        let ready_list: Vec<String> = state.orders.iter().filter(|o| !o.voided && o.stage == bhojantra_core::KdsStage::Ready).map(|o| format!("#{}", o.tracking)).collect();
        let extra = if ready_list.is_empty() { String::new() } else { format!(" Ready: {}.", ready_list.join(", ")) };
        return ("Live KDS", format!("Kitchen Display: {prep} preparing · {ready} ready to serve.{extra}"));
    }

    if low.contains("sales") || low.contains("today") || low.contains("revenue") || low.contains("cash") || low.contains("gst") {
        let paid_orders: Vec<_> = state.orders.iter().filter(|o| !o.voided && o.paid).collect();
        let rev: f64 = paid_orders.iter().map(|o| o.total_amount).sum();
        let gst_txt = if state.settings.tax_enabled {
            format!("GST {:.1}% ON", state.settings.default_tax.rate)
        } else {
            "Non-GST".to_owned()
        };
        return (
            "Live Finance",
            format!("Paid orders: {} · Collected revenue: {sym}{rev:.2} · Tax mode: {gst_txt}.", paid_orders.len()),
        );
    }

    if low.contains("branch") || low.contains("outlet") || low.contains("range") || low.contains("gps") || low.contains("geofence") {
        if let Some(out) = state.active_outlet() {
            let channels: Vec<&str> = state.enabled_order_types().into_iter().map(|ot| ot.label()).collect();
            return (
                "Live Branch",
                format!("Branch: {} ({})\nAddress: {}\nGPS Geofence: {:.5}, {:.5} · {:.0} m range\nEnabled Channels: {}", out.name, out.code, out.address, out.lat, out.lng, out.geofence_radius_m, channels.join(", ")),
            );
        }
    }

    if low.contains("track") || low.contains("history") || low.contains("ord-") || q.chars().filter(|c| c.is_ascii_digit()).count() >= 4 {
        let needle = q.split_whitespace().find(|w| w.to_uppercase().contains("ORD") || w.to_uppercase().contains("WA-") || w.chars().filter(|c| c.is_ascii_digit()).count() >= 4).unwrap_or(q);
        let hits = state.orders_for_customer(needle);
        if !hits.is_empty() {
            let lines: Vec<String> = hits.iter().take(5).map(|o| {
                let pay = if o.paid { "PAID" } else { "UNPAID" };
                format!("#{} · {} · {} ({pay}) · {sym}{:.2}", o.tracking, o.online_source_label(), o.stage.label(), o.total_amount)
            }).collect();
            return ("Order Tracker", format!("Found {} order(s):\n{}", hits.len(), lines.join("\n")));
        }
    }

    // Specific product name lookup
    if let Some(pr) = state.products.iter().find(|p| low.contains(&p.name.to_lowercase())) {
        let st = if pr.available { "Available now" } else { "Currently SOLD OUT" };
        return ("Live Menu", format!("{} — {sym}{:.2} · {st} · Stock: {} · {}", pr.name, pr.price, pr.in_stock, pr.description));
    }

    // Fallback to loaded on-device micro-llm (.bin checkpoint) if available!
    match try_generate_text(q, state.micro_llm_steps, state.micro_llm_temperature) {
        Ok((text, tok_s)) => {
            let _ = tok_s;
            ("micro-llm (.bin)", text)
        }
        Err(_) => (
            "Cafe Engine",
            "I couldn't match a live POS intent, and no llama2.c .bin checkpoint is loaded yet. Try asking about: menu, sold out, online orders, drafts, kitchen ready, today sales, branch range, or an order # like ORD-1001 — or load a .bin model below for offline micro-llm generation.".to_owned(),
        ),
    }
}

pub fn locate_bundled_models_dir() -> Option<std::path::PathBuf> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("MICRO_LLM_DATA_DIR") {
        let t = env_dir.trim();
        if !t.is_empty() {
            candidates.push(std::path::PathBuf::from(t));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // macOS: BHOJANTRA.app/Contents/MacOS/../Resources/micro-llm
            candidates.push(dir.join("../Resources/micro-llm"));
            // Windows & flat portable layout: <exe_dir>/micro-llm
            candidates.push(dir.join("micro-llm"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets/micro-llm"));
        candidates.push(cwd.join("native/assets/micro-llm"));
    }
    candidates.into_iter().find(|d| {
        d.join("stories260K.bin").is_file() && d.join("tok512_stories.bin").is_file()
    })
}

fn try_auto_load_bundled() -> RuntimeHolder {
    let mut holder = RuntimeHolder {
        model: None,
        tokenizer: None,
        summary: None,
        last_tok_s: 0.0,
        last_golden: None,
    };
    if let Some(dir) = locate_bundled_models_dir() {
        let mp = dir.join("stories260K.bin");
        let tp = dir.join("tok512_stories.bin");
        if let Ok(model) = Transformer::load_from_file(&mp, DEFAULT_MAX_MODEL_BYTES) {
            let mut sum = model.summary();
            sum.source_label = "stories260K.bin (bundled)".to_owned();
            if let Ok(tok) = Tokenizer::load_from_file(&tp, sum.config.vocab_size) {
                holder.model = Some(model);
                holder.tokenizer = Some(tok);
                holder.summary = Some(sum);
                return holder;
            }
        }
    }
    // Always fall back to the compiled-in MIT default checkpoint + tokenizer so
    // macOS, Windows (including standalone .exe), and Android need zero file setup.
    if let Ok((model, tok, sum)) = load_embedded_default_model() {
        holder.model = Some(model);
        holder.tokenizer = Some(tok);
        holder.summary = Some(sum);
    }
    holder
}

fn runtime() -> &'static Mutex<RuntimeHolder> {
    static HOLDER: OnceLock<Mutex<RuntimeHolder>> = OnceLock::new();
    HOLDER.get_or_init(|| Mutex::new(try_auto_load_bundled()))
}

pub fn render_tab(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(
        ui,
        "AI Chatbot, Offline Micro-LLM & Voice Callouts",
        "Live cafe assistant + pure-Rust llama2.c v0/v2 Q8_0 inference + retro formant 22050 Hz WAV callouts.",
        p,
    );
    ui.add_space(8.0);
    render_chatbot_card(ui, state, p);
    ui.add_space(10.0);
    render_card(ui, state, p);
}

/// Interactive in-app Chatbot powered by live `AppState` + optional loaded `micro-llm` `.bin` model.
pub fn render_chatbot_card(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let model_lbl = loaded_model_label();
    let mut pending_send: Option<String> = None;
    let mut speak_text: Option<String> = None;

    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Bhojanantra AI Chatbot").size(16.0).strong().color(p.ink));
            if let Some(ref ml) = model_lbl {
                pill(ui, &format!("micro-llm · {ml}"), PillTone::Ok, p);
            } else {
                pill(ui, "Cafe Engine · No .bin Loaded", PillTone::Info, p);
            }
            if ui.small_button("Clear Chat").clicked() {
                chat_log().lock().unwrap_or_else(|e| e.into_inner()).truncate(1);
            }
        });
        ui.add_space(6.0);

        // Quick-ask chips covering real POS, KDS, Online Orders & Branch workflows
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
            for (lbl, q) in [
                ("Menu & Prices", "menu"),
                ("Sold Out", "sold out"),
                ("Online Pending", "online pending"),
                ("Draft Bills", "draft bills"),
                ("Kitchen Ready", "kitchen ready"),
                ("Today Sales", "today sales"),
                ("Branch Range", "branch range"),
                ("Track ORD-1001", "track ORD-1001"),
            ] {
                if chip_tab(ui, lbl, false, p).clicked() {
                    pending_send = Some(q.to_owned());
                }
            }
        });
        ui.add_space(8.0);

        // Scrollable chat history
        let msgs = chat_log().lock().unwrap_or_else(|e| e.into_inner()).clone();
        egui::ScrollArea::vertical()
            .id_salt("micro_llm_chat_scroll")
            .max_height(240.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for m in &msgs {
                    let fill = if m.from_user {
                        p.coral.gamma_multiply(0.18)
                    } else {
                        p.surface_elev
                    };
                    let stroke_col = if m.from_user { p.coral.gamma_multiply(0.65) } else { p.line };
                    Frame::new()
                        .fill(fill)
                        .stroke(Stroke::new(1.0, stroke_col))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(if m.from_user { "You" } else { m.engine })
                                        .size(10.8)
                                        .strong()
                                        .color(if m.from_user { p.coral_ink } else { p.ok_ink }),
                                );
                                if !m.from_user && ui.small_button("Speak").clicked() {
                                    speak_text = Some(m.text.clone());
                                }
                            });
                            ui.add(egui::Label::new(RichText::new(&m.text).size(12.6).color(p.ink)).wrap());
                        });
                    ui.add_space(5.0);
                }
            });

        ui.add_space(6.0);
        let mut inp = chat_input_buf().lock().unwrap_or_else(|e| e.into_inner());
        ui.horizontal(|ui| {
            let te = ui.add(
                egui::TextEdit::singleline(&mut *inp)
                    .hint_text("Ask anything about orders, menu, sales, branch GPS, or loaded micro-llm...")
                    .desired_width((ui.available_width() - 88.0).max(160.0))
                    .margin(Margin::symmetric(10, 7)),
            );
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (btn_primary(ui, "Send", p, 32.0).clicked() || enter) && !inp.trim().is_empty() {
                pending_send = Some(inp.trim().to_owned());
                inp.clear();
            }
        });
    });

    if let Some(q) = pending_send {
        let (engine, reply) = answer_chat_query(state, &q);
        let mut log = chat_log().lock().unwrap_or_else(|e| e.into_inner());
        log.push(ChatMessage { from_user: true, text: q, engine: "You" });
        log.push(ChatMessage { from_user: false, text: reply, engine });
        if log.len() > 60 {
            let excess = log.len() - 60;
            log.drain(0..excess);
        }
    }
    if let Some(txt) = speak_text {
        let short: String = txt.lines().next().unwrap_or(&txt).chars().take(120).collect();
        match play_voice_callout(&short, state.micro_llm_voice_preset_idx) {
            Ok(summary) => {
                state.micro_llm_voice_summary = summary;
                state.push_toast(ToastKind::Success, "Playing offline voice callout (WAV)");
            }
            Err(e) => state.push_toast(ToastKind::Error, e),
        }
    }
}

pub fn render_card(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    if state.micro_llm_dir.trim().is_empty() {
        if let Some(dir) = locate_bundled_models_dir() {
            state.micro_llm_dir = dir.to_string_lossy().into_owned();
        }
    }
    let (loaded_summary, last_tok_s, last_golden) = {
        let guard = runtime().lock().expect("micro-llm mutex");
        (guard.summary.clone(), guard.last_tok_s, guard.last_golden)
    };

    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Micro-LLM Engine (Pure Rust)")
                    .size(16.0)
                    .strong()
                    .color(p.ink),
            );
            if let Some(ref sum) = loaded_summary {
                pill(ui, &format!("Loaded · {}", sum.format_label), PillTone::Ok, p);
                if last_tok_s > 0.0 {
                    pill(ui, &format!("{last_tok_s:.1} tok/s"), PillTone::Info, p);
                }
            } else {
                pill(ui, "No .bin Loaded", PillTone::Warn, p);
            }
            if let Some(ok) = last_golden {
                pill(
                    ui,
                    if ok { "Golden Match" } else { "Golden Mismatch" },
                    if ok { PillTone::Ok } else { PillTone::Bad },
                    p,
                );
            }
        });
        ui.add_space(4.0);
        if let Some(ref sum) = loaded_summary {
            ui.label(
                RichText::new(format!(
                    "{} · dim {} · {} layers · {} heads/{} kv · vocab {} · seq {} · ~{} params",
                    sum.source_label,
                    sum.config.dim,
                    sum.config.n_layers,
                    sum.config.n_heads,
                    sum.config.n_kv_heads,
                    sum.config.vocab_size,
                    sum.config.seq_len,
                    sum.approx_params
                ))
                .size(12.2)
                .color(p.muted),
            );
        } else {
            ui.label(
                RichText::new(
                    "Default MIT model (stories260K.bin + tok512_stories.bin) is embedded inside BHOJANTRA — click Restore Embedded Default below or load a custom .bin checkpoint.",
                )
                .size(12.2)
                .color(p.muted),
            );
        }

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if btn_primary(ui, "Run Self-Test (v0 + Q8_0 + WAV)", p, 32.0).clicked() {
                let rep = run_synthetic_self_test();
                state.micro_llm_self_test = format!(
                    "{} · v0={} ({} tok) · Q8_0={} ({} tok) · WAV={} B ({} ms, RMS {:.3}) · {:.1} ms",
                    if rep.ok { "PASS" } else { "FAIL" },
                    rep.v0_ok,
                    rep.v0_tokens_generated,
                    rep.q8_0_ok,
                    rep.q8_0_tokens_generated,
                    rep.wav_bytes,
                    rep.wav_duration_ms,
                    rep.wav_rms_energy,
                    rep.elapsed_ms
                );
                state.push_toast(
                    if rep.ok { ToastKind::Success } else { ToastKind::Error },
                    &rep.detail,
                );
            }
            if loaded_summary.is_some() {
                if btn_secondary(ui, "Verify Golden (48 tok)", p, 32.0).clicked() {
                    let res = {
                        let mut guard = runtime().lock().expect("micro-llm mutex");
                        let RuntimeHolder {
                            model,
                            tokenizer,
                            last_tok_s,
                            last_golden,
                            ..
                        } = &mut *guard;
                        match (model.as_mut(), tokenizer.as_ref()) {
                            (Some(m), Some(t)) => {
                                let out = m.generate(
                                    t,
                                    &GenerationRequest {
                                        prompt: STORIES260K_GOLDEN_PROMPT.to_owned(),
                                        steps: STORIES260K_GOLDEN_STEPS,
                                        temperature: 0.0,
                                        top_p: 0.9,
                                        seed: 1,
                                    },
                                );
                                match out {
                                    Ok(r) => {
                                        *last_tok_s = r.tok_per_sec;
                                        let matched = r.text == STORIES260K_GOLDEN_OUTPUT;
                                        *last_golden = Some(matched);
                                        Ok((matched, r.text, r.tok_per_sec))
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                            _ => Err("No model loaded".to_owned()),
                        }
                    };
                    match res {
                        Ok((matched, text, tps)) => {
                            state.micro_llm_output = text;
                            state.push_toast(
                                if matched { ToastKind::Success } else { ToastKind::Warning },
                                format!(
                                    "Golden check: {} ({tps:.1} tok/s)",
                                    if matched { "EXACT MATCH" } else { "Different output" }
                                ),
                            );
                        }
                        Err(e) => state.push_toast(ToastKind::Error, e),
                    }
                }
                if btn_danger(ui, "Unload Model", p, 32.0).clicked() {
                    let mut guard = runtime().lock().expect("micro-llm mutex");
                    guard.model = None;
                    guard.tokenizer = None;
                    guard.summary = None;
                    guard.last_tok_s = 0.0;
                    guard.last_golden = None;
                    state.push_toast(ToastKind::Info, "Unloaded checkpoint from memory");
                }
            } else if btn_secondary(ui, "Restore Embedded Default", p, 32.0).clicked() {
                match load_embedded_default_model() {
                    Ok((m, t, s)) => {
                        let mut guard = runtime().lock().expect("micro-llm mutex");
                        guard.model = Some(m);
                        guard.tokenizer = Some(t);
                        guard.summary = Some(s);
                        guard.last_tok_s = 0.0;
                        guard.last_golden = None;
                        state.push_toast(
                            ToastKind::Success,
                            "Restored embedded stories260K.bin + tok512_stories.bin",
                        );
                    }
                    Err(e) => state.push_toast(ToastKind::Error, e),
                }
            }
        });

        if !state.micro_llm_self_test.is_empty() {
            ui.add_space(6.0);
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(&state.micro_llm_self_test)
                            .font(egui::FontId::monospace(12.0))
                            .color(p.ink),
                    );
                });
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(RichText::new("Checkpoint Loader (.bin + tokenizer.bin)").size(14.0).strong().color(p.ink));
        ui.add_space(4.0);
        ui.label(RichText::new("Models Directory").size(12.0).color(p.muted));
        ui.add(
            egui::TextEdit::singleline(&mut state.micro_llm_dir)
                .hint_text("Path to folder containing stories260K.bin & tok512_stories.bin")
                .desired_width(420.0),
        );
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Checkpoint Filename").size(12.0).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut state.micro_llm_model_file).desired_width(200.0));
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("Tokenizer Filename").size(12.0).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut state.micro_llm_tok_file).desired_width(200.0));
            });
        });

        if !state.micro_llm_dir.trim().is_empty() {
            let files = list_models_in_dir(Path::new(state.micro_llm_dir.trim()));
            if !files.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for f in files.iter().take(6) {
                        if chip_tab(
                            ui,
                            &format!("{} ({} KB)", f.file_name, f.size_bytes / 1024),
                            false,
                            p,
                        )
                        .clicked()
                        {
                            if f.kind == "tokenizer" {
                                state.micro_llm_tok_file = f.file_name.clone();
                            } else {
                                state.micro_llm_model_file = f.file_name.clone();
                            }
                        }
                    }
                });
            }
        }

        ui.add_space(6.0);
        if btn_secondary(ui, "Load Model & Tokenizer", p, 32.0).clicked() {
            let dir_str = state.micro_llm_dir.trim();
            if dir_str.is_empty() {
                state.push_toast(ToastKind::Warning, "Enter a models directory path first");
            } else {
                let root = Path::new(dir_str);
                let loaded = resolve_safe_model_path(root, &state.micro_llm_model_file)
                    .and_then(|mp| {
                        let m = Transformer::load_from_file(&mp, DEFAULT_MAX_MODEL_BYTES)?;
                        let s = m.summary();
                        let tp = resolve_safe_model_path(root, &state.micro_llm_tok_file)?;
                        let t = Tokenizer::load_from_file(&tp, s.config.vocab_size)?;
                        Ok((m, t, s))
                    });
                match loaded {
                    Ok((m, t, s)) => {
                        let label = format!("Loaded {} ({})", s.source_label, s.format_label);
                        let mut guard = runtime().lock().expect("micro-llm mutex");
                        guard.model = Some(m);
                        guard.tokenizer = Some(t);
                        guard.summary = Some(s);
                        guard.last_golden = None;
                        guard.last_tok_s = 0.0;
                        state.push_toast(ToastKind::Success, label);
                    }
                    Err(err) => state.push_toast(ToastKind::Error, err),
                }
            }
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(RichText::new("Offline Prompt Inference").size(14.0).strong().color(p.ink));
        ui.add(
            egui::TextEdit::singleline(&mut state.micro_llm_prompt)
                .desired_width(420.0),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Steps").size(12.0).color(p.muted));
            ui.add(egui::Slider::new(&mut state.micro_llm_steps, 8..=128));
            ui.label(RichText::new("Temp").size(12.0).color(p.muted));
            ui.add(egui::Slider::new(&mut state.micro_llm_temperature, 0.0..=1.2).step_by(0.05));
            if btn_primary(ui, "Generate", p, 32.0).clicked() {
                let res = {
                    let mut guard = runtime().lock().expect("micro-llm mutex");
                    let RuntimeHolder {
                        model,
                        tokenizer,
                        last_tok_s,
                        ..
                    } = &mut *guard;
                    match (model.as_mut(), tokenizer.as_ref()) {
                        (Some(m), Some(t)) => {
                            let r = m.generate(
                                t,
                                &GenerationRequest {
                                    prompt: state.micro_llm_prompt.clone(),
                                    steps: state.micro_llm_steps,
                                    temperature: state.micro_llm_temperature,
                                    top_p: 0.9,
                                    seed: 1,
                                },
                            );
                            if let Ok(ref ok) = r {
                                *last_tok_s = ok.tok_per_sec;
                            }
                            r
                        }
                        _ => Err("No .bin model loaded — load a checkpoint above first.".to_owned()),
                    }
                };
                match res {
                    Ok(ok) => {
                        state.micro_llm_output = ok.text;
                        state.push_toast(
                            ToastKind::Success,
                            format!("Generated {} tokens @ {:.1} tok/s", ok.tokens_generated, ok.tok_per_sec),
                        );
                    }
                    Err(e) => state.push_toast(ToastKind::Warning, e),
                }
            }
        });
        if !state.micro_llm_output.is_empty() {
            ui.add_space(6.0);
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(&state.micro_llm_output).size(13.5).color(p.ink));
                });
        }
    });

    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Retro Formant Voice Callouts (Clean-Room PCM WAV)").size(15.5).strong().color(p.ink));
        ui.label(
            RichText::new("<= 75-char clause splitting + cafe acronym respellings (UPI, KOT, ₹/INR, CWC).")
                .size(12.2)
                .color(p.muted),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for (idx, preset) in VOICE_PRESETS.iter().enumerate() {
                if chip_tab(ui, preset.label, state.micro_llm_voice_preset_idx == idx, p).clicked() {
                    state.micro_llm_voice_preset_idx = idx;
                }
            }
        });
        ui.add_space(6.0);
        let profile = VOICE_PRESETS
            .get(state.micro_llm_voice_preset_idx)
            .copied()
            .unwrap_or(VOICE_PRESETS[0]);
        ui.label(
            RichText::new(format!(
                "{} — speed {} · pitch {} · throat {} · mouth {}",
                profile.note, profile.speed, profile.pitch, profile.throat, profile.mouth
            ))
            .size(12.0)
            .color(p.muted),
        );
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.micro_llm_voice_text)
                .desired_width(400.0),
        );
        ui.add_space(6.0);
        if btn_primary(ui, "Synthesize & Play Callout WAV", p, 32.0).clicked() {
            match play_voice_callout(&state.micro_llm_voice_text, state.micro_llm_voice_preset_idx) {
                Ok(summary) => {
                    state.micro_llm_voice_summary = summary;
                    state.push_toast(
                        ToastKind::Success,
                        format!("Synthesized & played callout WAV ({})", profile.label),
                    );
                }
                Err(e) => state.push_toast(ToastKind::Error, e),
            }
        }
        if !state.micro_llm_voice_summary.is_empty() {
            ui.add_space(6.0);
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(&state.micro_llm_voice_summary)
                            .font(egui::FontId::monospace(12.0))
                            .color(p.ink),
                    );
                });
        }
    });

    #[cfg(not(target_os = "android"))]
    {
        ui.add_space(10.0);
        glass_card(ui, p, |ui| {
            let ports = scan_serial_ports();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("ESP32-S3 Hardware Bridge (Desktop Only)").size(15.0).strong().color(p.ink));
                if ports.is_empty() {
                    pill(ui, "No Board Plugged In", PillTone::Warn, p);
                } else {
                    pill(ui, &format!("{} Serial Port(s)", ports.len()), PillTone::Ok, p);
                }
            });
            ui.add_space(4.0);
            if ports.is_empty() {
                ui.label(
                    RichText::new("No /dev/cu.usbmodem* or /dev/ttyACM* ESP32-S3 device detected on this machine.")
                        .size(12.2)
                        .color(p.muted),
                );
            } else {
                for port in &ports {
                    ui.label(
                        RichText::new(format!("• {} ({})", port.device_path, port.kind))
                            .font(egui::FontId::monospace(12.0))
                            .color(p.ink),
                    );
                }
            }
            ui.add_space(6.0);
            for spec in &MCU_BUDGET_SPECS {
                ui.label(
                    RichText::new(format!(
                        "{} — {} MB PSRAM / {} MB Flash · {} · {}",
                        spec.board, spec.psram_mb, spec.flash_mb, spec.recommended_format, spec.measured_tok_s
                    ))
                    .size(12.0)
                    .color(p.muted),
                );
            }
        });
    }
}
