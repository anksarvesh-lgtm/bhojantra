//! Clean-room pure-Rust retro formant speech / KDS token-callout WAV generator.
//!
//! Produces playable 22,050 Hz, 8-bit unsigned mono PCM RIFF `.wav` audio using
//! harmonic glottal oscillators, dual-band formant resonances, noise fricatives,
//! and clause-bounded pacing (`<= 75` characters per utterance). Contains zero
//! third-party C/assembly synthesizer code.

use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

pub const WAV_SAMPLE_RATE: u32 = 22_050;
pub const CLAUSE_MAX_CHARS: usize = 75;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceProfile {
    pub id: &'static str,
    pub label: &'static str,
    pub speed: u8,
    pub pitch: u8,
    pub throat: u8,
    pub mouth: u8,
    pub note: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoicePreset {
    ClassicBot,
    BrightSprite,
    LittleAutomaton,
    DeepHost,
    WarmElder,
    CosmicSignal,
    ClearCounter,
}

impl VoicePreset {
    pub const ALL: [VoicePreset; 7] = [
        VoicePreset::ClearCounter,
        VoicePreset::ClassicBot,
        VoicePreset::LittleAutomaton,
        VoicePreset::BrightSprite,
        VoicePreset::DeepHost,
        VoicePreset::WarmElder,
        VoicePreset::CosmicSignal,
    ];

    pub fn from_id(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "classic_bot" | "classic" | "bot" => VoicePreset::ClassicBot,
            "bright_sprite" | "sprite" => VoicePreset::BrightSprite,
            "little_automaton" | "automaton" | "robot" => VoicePreset::LittleAutomaton,
            "deep_host" | "deep" => VoicePreset::DeepHost,
            "warm_elder" | "elder" => VoicePreset::WarmElder,
            "cosmic_signal" | "cosmic" => VoicePreset::CosmicSignal,
            _ => VoicePreset::ClearCounter,
        }
    }

    pub fn profile(self) -> VoiceProfile {
        VOICE_PRESETS
            .iter()
            .copied()
            .find(|p| p.id == self.id())
            .unwrap_or(VOICE_PRESETS[0])
    }

    pub fn id(self) -> &'static str {
        match self {
            VoicePreset::ClearCounter => "clear_counter",
            VoicePreset::ClassicBot => "classic_bot",
            VoicePreset::LittleAutomaton => "little_automaton",
            VoicePreset::BrightSprite => "bright_sprite",
            VoicePreset::DeepHost => "deep_host",
            VoicePreset::WarmElder => "warm_elder",
            VoicePreset::CosmicSignal => "cosmic_signal",
        }
    }
}

pub const VOICE_PRESETS: [VoiceProfile; 7] = [
    VoiceProfile {
        id: "clear_counter",
        label: "Clear Counter",
        speed: 96,
        pitch: 88,
        throat: 116,
        mouth: 124,
        note: "Balanced clarity for KDS & token callouts",
    },
    VoiceProfile {
        id: "classic_bot",
        label: "Classic Bot",
        speed: 72,
        pitch: 64,
        throat: 128,
        mouth: 128,
        note: "Retro neutral formant timbre",
    },
    VoiceProfile {
        id: "little_automaton",
        label: "Little Automaton",
        speed: 92,
        pitch: 60,
        throat: 190,
        mouth: 190,
        note: "Bright crisp robotic alert tone",
    },
    VoiceProfile {
        id: "bright_sprite",
        label: "Bright Sprite",
        speed: 72,
        pitch: 64,
        throat: 110,
        mouth: 160,
        note: "Light high-mouth playful timbre",
    },
    VoiceProfile {
        id: "deep_host",
        label: "Deep Host",
        speed: 82,
        pitch: 72,
        throat: 110,
        mouth: 105,
        note: "Lower resonant dining hall callout",
    },
    VoiceProfile {
        id: "warm_elder",
        label: "Warm Elder",
        speed: 82,
        pitch: 32,
        throat: 145,
        mouth: 145,
        note: "Slow gentle high-frequency contour",
    },
    VoiceProfile {
        id: "cosmic_signal",
        label: "Cosmic Signal",
        speed: 100,
        pitch: 64,
        throat: 150,
        mouth: 200,
        note: "Fast metallic chime-style voice",
    },
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CafeRespelling {
    pub find: &'static str,
    pub replace: &'static str,
}

/// Pronunciation respellings tuned for short POS/KDS token callouts.
pub const RESPELLINGS: [CafeRespelling; 8] = [
    CafeRespelling { find: "₹", replace: "rupees " },
    CafeRespelling { find: "INR", replace: "rupees" },
    CafeRespelling { find: "UPI", replace: "you pee eye" },
    CafeRespelling { find: "KOT", replace: "kay oh tee" },
    CafeRespelling { find: "KDS", replace: "kitchen screen" },
    CafeRespelling { find: "CWC", replace: "campus wali coffee" },
    CafeRespelling { find: "ONLINE", replace: "on line" },
    CafeRespelling { find: "ZERO", replace: "zeero" },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SynthesizedAudio {
    pub clauses: Vec<String>,
    pub respelled_text: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub duration_ms: u32,
    pub rms_energy: f32,
    pub preset_id: String,
    #[serde(skip_serializing)]
    pub wav_bytes: Vec<u8>,
}

/// Replaces common café acronyms and symbols with pronounceable phrases.
pub fn apply_cafe_respellings(input: &str) -> String {
    let mut out = input.to_owned();
    for rule in RESPELLINGS {
        if rule.find == "₹" {
            out = out.replace(rule.find, rule.replace);
        } else {
            // Case-insensitive whole-word replacement without regex overhead.
            let words: Vec<String> = out
                .split_whitespace()
                .map(|w| {
                    let clean = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                    if clean.eq_ignore_ascii_case(rule.find) {
                        w.replacen(clean, rule.replace, 1)
                    } else {
                        w.to_owned()
                    }
                })
                .collect();
            out = words.join(" ");
        }
    }
    out
}

/// Splits text into clean clauses of at most `CLAUSE_MAX_CHARS` (75) bytes/chars
/// so embedded speech buffers never overflow.
pub fn split_clauses_max_75(text: &str) -> Vec<String> {
    let clean = text.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    let mut clauses = Vec::new();
    let mut current = String::new();
    for word in clean.split_whitespace() {
        let word_len = word.chars().count();
        if current.is_empty() {
            if word_len <= CLAUSE_MAX_CHARS {
                current.push_str(word);
            } else {
                let mut chunk = String::new();
                for ch in word.chars() {
                    if chunk.chars().count() >= CLAUSE_MAX_CHARS {
                        clauses.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(ch);
                }
                if !chunk.is_empty() {
                    current = chunk;
                }
            }
        } else if current.chars().count() + 1 + word_len <= CLAUSE_MAX_CHARS {
            current.push(' ');
            current.push_str(word);
        } else {
            clauses.push(std::mem::take(&mut current));
            current.push_str(word.chars().take(CLAUSE_MAX_CHARS).collect::<String>().as_str());
        }
        if current.ends_with(['.', '!', '?']) {
            clauses.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        clauses.push(current);
    }
    clauses
}

/// Maps a lowercase ASCII char to `(f1_hz, f2_hz, voiced, noise_mix, dur_scale)`.
fn char_formant(c: char) -> (f32, f32, bool, f32, f32) {
    match c {
        'a' => (730.0, 1090.0, true, 0.04, 1.15),
        'e' => (530.0, 1840.0, true, 0.04, 1.05),
        'i' => (270.0, 2290.0, true, 0.03, 1.00),
        'o' => (570.0, 840.0, true, 0.04, 1.15),
        'u' => (300.0, 870.0, true, 0.03, 1.05),
        'y' => (320.0, 2100.0, true, 0.05, 0.85),
        's' | 'z' | 'x' => (1800.0, 3900.0, c == 'z', 0.82, 0.72),
        'f' | 'h' | 'v' => (1100.0, 2600.0, c == 'v', 0.70, 0.65),
        'm' | 'n' | 'l' | 'r' | 'w' => (420.0, 1250.0, true, 0.08, 0.80),
        'p' | 't' | 'k' | 'b' | 'd' | 'g' | 'c' | 'j' | 'q' => {
            (620.0, 1750.0, matches!(c, 'b' | 'd' | 'g' | 'j'), 0.45, 0.52)
        }
        '0'..='9' => {
            let d = (c as u8 - b'0') as f32;
            (380.0 + d * 42.0, 1000.0 + d * 120.0, true, 0.12, 0.95)
        }
        ' ' => (0.0, 0.0, false, 0.0, 0.55),
        ',' | ';' | ':' => (0.0, 0.0, false, 0.0, 1.10),
        '.' | '!' | '?' => (0.0, 0.0, false, 0.0, 1.65),
        _ => (0.0, 0.0, false, 0.0, 0.30),
    }
}

/// Synthesizes a retro dual-formant mono 22,050 Hz 8-bit unsigned PCM RIFF WAV.
pub fn synthesize_wav(text: &str, profile: &VoiceProfile) -> SynthesizedAudio {
    let respelled = apply_cafe_respellings(text);
    let clauses = split_clauses_max_75(&respelled);
    let f0_base = 88.0 + (profile.pitch as f32) * 1.15;
    let speed_factor = (72.0 / (profile.speed.max(24) as f32)).clamp(0.45, 2.2);
    let base_char_samples = (WAV_SAMPLE_RATE as f32 * 0.068 * speed_factor) as usize;
    let f1_scale = (profile.throat as f32 / 128.0).clamp(0.65, 1.65);
    let f2_scale = (profile.mouth as f32 / 128.0).clamp(0.65, 1.65);

    let mut pcm = Vec::<u8>::with_capacity(WAV_SAMPLE_RATE as usize);
    let mut noise_state: u32 = 0xCAFE_BABE;
    let mut phase_f0 = 0.0f32;
    let mut phase_f1 = 0.0f32;
    let mut phase_f2 = 0.0f32;
    let mut sum_sq = 0.0f64;

    // Short attention chime for KDS / counter clarity (80ms)
    let chime_samples = (WAV_SAMPLE_RATE as f32 * 0.08) as usize;
    for i in 0..chime_samples {
        let t = i as f32 / WAV_SAMPLE_RATE as f32;
        let env = (1.0 - (i as f32 / chime_samples as f32)).powi(2);
        let sig = ((t * TAU * 660.0).sin() * 0.35 + (t * TAU * 990.0).sin() * 0.2) * env;
        let s = (128.0 + sig * 100.0).round().clamp(0.0, 255.0) as u8;
        pcm.push(s);
        sum_sq += (sig as f64) * (sig as f64);
    }

    for (ci, clause) in clauses.iter().enumerate() {
        let chars: Vec<char> = clause.chars().collect();
        let total = chars.len().max(1);
        for (idx, ch) in chars.into_iter().enumerate() {
            let (f1, f2, voiced, noise_mix, dur_scale) = char_formant(ch.to_ascii_lowercase());
            let n = ((base_char_samples as f32) * dur_scale).max(40.0) as usize;
            let contour = 1.0 + 0.06 * ((idx as f32 / total as f32) * std::f32::consts::PI).sin();
            let f0 = f0_base * contour * if ci % 2 == 1 { 1.03 } else { 1.0 };

            if f1 == 0.0 && noise_mix == 0.0 {
                pcm.extend(std::iter::repeat(128u8).take(n));
                continue;
            }
            for i in 0..n {
                let u = i as f32 / n as f32;
                let env = if u < 0.14 {
                    u / 0.14
                } else if u > 0.82 {
                    ((1.0 - u) / 0.18).max(0.0)
                } else {
                    1.0
                };
                phase_f0 = (phase_f0 + f0 / WAV_SAMPLE_RATE as f32).fract();
                phase_f1 = (phase_f1 + (f1 * f1_scale) / WAV_SAMPLE_RATE as f32).fract();
                phase_f2 = (phase_f2 + (f2 * f2_scale) / WAV_SAMPLE_RATE as f32).fract();

                noise_state = noise_state.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = ((noise_state >> 16) as f32 / 32768.0) - 1.0;

                let glottal = if voiced {
                    // Rich harmonic buzz mimicking classic formant speech chips
                    let saw = 2.0 * phase_f0 - 1.0;
                    let formants = 0.62 * (phase_f1 * TAU).sin() + 0.38 * (phase_f2 * TAU).sin();
                    (0.35 * saw + 0.65 * formants) * (1.0 - noise_mix * 0.5)
                } else {
                    0.0
                };
                let sample = (glottal + noise * noise_mix * 0.55) * env * 0.72;
                sum_sq += (sample as f64) * (sample as f64);
                let u8_sample = (128.0 + sample * 112.0).round().clamp(0.0, 255.0) as u8;
                pcm.push(u8_sample);
            }
        }
        // Small gap between clauses
        pcm.extend(std::iter::repeat(128u8).take(WAV_SAMPLE_RATE as usize / 12));
    }

    let rms_energy = if pcm.is_empty() {
        0.0
    } else {
        (sum_sq / pcm.len() as f64).sqrt() as f32
    };
    let duration_ms = ((pcm.len() as u64) * 1000 / WAV_SAMPLE_RATE as u64) as u32;
    let wav_bytes = encode_riff_wav_u8(&pcm, WAV_SAMPLE_RATE);

    SynthesizedAudio {
        clauses,
        respelled_text: respelled,
        sample_rate: WAV_SAMPLE_RATE,
        channels: 1,
        bits_per_sample: 8,
        duration_ms,
        rms_energy,
        preset_id: profile.id.to_owned(),
        wav_bytes,
    }
}

fn encode_riff_wav_u8(pcm: &[u8], sample_rate: u32) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let riff_size = data_len + 36;
    let mut wav = Vec::with_capacity(pcm.len() + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk len
    wav.extend_from_slice(&1u16.to_le_bytes()); // uncompressed PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes()); // byte rate
    wav.extend_from_slice(&1u16.to_le_bytes()); // block align
    wav.extend_from_slice(&8u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respellings_and_clause_limit_enforce_75_chars() {
        let out = apply_cafe_respellings("CWC KOT 12 ONLINE UPI ₹250 ZERO");
        assert!(out.contains("campus wali coffee"));
        assert!(out.contains("kay oh tee"));
        assert!(out.contains("on line"));
        assert!(out.contains("you pee eye"));
        assert!(out.contains("rupees"));
        assert!(out.contains("zeero"));

        let long = "Order number forty two for Campus wali coffee is ready at the main pickup counter right now please collect your hot masala chai and cold coffee";
        let clauses = split_clauses_max_75(long);
        assert!(clauses.len() >= 2);
        for c in clauses {
            assert!(c.chars().count() <= CLAUSE_MAX_CHARS, "clause too long: {c}");
        }
    }

    #[test]
    fn synthesize_wav_emits_valid_riff_header_and_signal() {
        let audio = synthesize_wav("KOT 4 ready", &VoicePreset::ClearCounter.profile());
        assert_eq!(&audio.wav_bytes[0..4], b"RIFF");
        assert_eq!(&audio.wav_bytes[8..12], b"WAVE");
        assert_eq!(&audio.wav_bytes[12..16], b"fmt ");
        assert_eq!(&audio.wav_bytes[36..40], b"data");
        assert!(audio.rms_energy > 0.05);
        assert!(audio.duration_ms > 200);
    }
}
