//! Clean-room pure-Rust tiny-LLM inference & offline voice callout engine for
//! Campus wali coffee / BHOJANTRA (Android, Windows, and macOS).
//!
//! - Supports `llama2.c` `v0` (fp32) and `v2` (`Q8_0`, magic `0x616b3432`) `.bin`
//!   checkpoints and SentencePiece `tokenizer.bin` vocabularies.
//! - Clean-room pure-Rust retro formant PCM WAV synthesis with `<= 75`-char
//!   clause chunking and cafe pronunciation respelling (zero third-party C code).
//! - Desktop-only ESP32-S3 serial port scanner (excluded on Android).

pub mod hardware;
pub mod transformer;
pub mod voice;

pub use hardware::{scan_serial_ports, McuBudgetSpec, SerialPortInfo, MCU_BUDGET_SPECS};
pub use transformer::{
    build_synthetic_q8_model, build_synthetic_v0_model, GenerationRequest, GenerationResult,
    ModelConfig, ModelFormat, ModelSummary, Tokenizer, Transformer, DEFAULT_MAX_MODEL_BYTES,
    DEFAULT_MAX_STEPS,
};
pub use voice::{
    apply_cafe_respellings, split_clauses_max_75, synthesize_wav, CafeRespelling,
    SynthesizedAudio, VoicePreset, VoiceProfile, CLAUSE_MAX_CHARS, RESPELLINGS, VOICE_PRESETS,
};

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// Prompt and greedy 48-step expected output for verifying `stories260K.bin` +
/// `tok512_stories.bin` determinism across CPU/MCU hosts.
pub const STORIES260K_GOLDEN_PROMPT: &str = "Once upon a time";
pub const STORIES260K_GOLDEN_STEPS: usize = 48;
pub const STORIES260K_GOLDEN_OUTPUT: &str =
    "Once upon a time, there was a little girl named Lily. She loved to play outside in the park. One day, she saw a big, red ball. She wanted to";

/// Embedded MIT-licensed default `stories260K.bin` checkpoint (from
/// `micro-llm/esp32-llm/data/` / `karpathy/tinyllamas`). Eliminates any manual
/// file loading across macOS, Windows (incl. standalone `.exe`), and Android.
pub const EMBEDDED_STORIES260K_BYTES: &[u8] =
    include_bytes!("../../../assets/micro-llm/stories260K.bin");
/// Embedded MIT-licensed `tok512_stories.bin` vocabulary matching `stories260K.bin`.
pub const EMBEDDED_TOK512_BYTES: &[u8] =
    include_bytes!("../../../assets/micro-llm/tok512_stories.bin");
/// Embedded MIT-licensed 32k Llama-2 `tokenizer.bin` (from `micro-llm/third_party/llama2.c/`).
pub const EMBEDDED_LLAMA2_32K_TOK_BYTES: &[u8] =
    include_bytes!("../../../assets/micro-llm/tokenizer.bin");

/// Loads the built-in embedded MIT `stories260K.bin` + `tok512_stories.bin` pair
/// purely from memory with zero filesystem setup required.
pub fn load_embedded_default_model() -> Result<(Transformer, Tokenizer, ModelSummary), String> {
    let model = Transformer::from_bytes(
        EMBEDDED_STORIES260K_BYTES,
        "stories260K.bin (embedded default)".to_owned(),
    )?;
    let summary = model.summary();
    let tok = Tokenizer::from_bytes(EMBEDDED_TOK512_BYTES, summary.config.vocab_size)?;
    Ok((model, tok, summary))
}

/// File entry discovered inside a configured models directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelFileEntry {
    pub file_name: String,
    pub size_bytes: u64,
    pub kind: String,
}

/// Result of running the built-in synthetic v0 + v2 Q8_0 + WAV sanity suite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfTestReport {
    pub ok: bool,
    pub v0_ok: bool,
    pub q8_0_ok: bool,
    pub wav_ok: bool,
    pub v0_tokens_generated: usize,
    pub q8_0_tokens_generated: usize,
    pub wav_bytes: usize,
    pub wav_duration_ms: u32,
    pub wav_rms_energy: f32,
    pub elapsed_ms: f64,
    pub sample_output: String,
    pub detail: String,
}

/// Safely resolves `rel_name` inside `root_dir`, rejecting absolute paths,
/// parent traversal (`..`), empty names, and symlinks escaping `root_dir`.
pub fn resolve_safe_model_path(root_dir: &Path, rel_name: &str) -> Result<PathBuf, String> {
    let trimmed = rel_name.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err("Model filename must be 1..=200 characters".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("Invalid null byte in model filename".to_owned());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err("Absolute model paths are not allowed".to_owned());
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return Err("Path traversal components are not allowed".to_owned()),
        }
    }
    let canon_root = root_dir
        .canonicalize()
        .map_err(|e| format!("Models directory unavailable: {e}"))?;
    let joined = canon_root.join(rel);
    let canon_target = joined
        .canonicalize()
        .map_err(|e| format!("Model file not found: {e}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err("Resolved model path escapes configured models directory".to_owned());
    }
    let meta = fs::metadata(&canon_target)
        .map_err(|e| format!("Cannot read model metadata: {e}"))?;
    if !meta.is_file() {
        return Err("Target path is not a regular file".to_owned());
    }
    Ok(canon_target)
}

/// Lists `.bin` checkpoint and tokenizer files directly inside `root_dir`.
pub fn list_models_in_dir(root_dir: &Path) -> Vec<ModelFileEntry> {
    let Ok(rd) = fs::read_dir(root_dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".bin") {
            continue;
        }
        let kind = if lower.contains("tok") {
            "tokenizer".to_owned()
        } else {
            "checkpoint".to_owned()
        };
        entries.push(ModelFileEntry {
            file_name: name.to_owned(),
            size_bytes: meta.len(),
            kind,
        });
    }
    entries.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    entries
}

/// Runs deterministic built-in verification for v0 fp32 inference, v2 Q8_0
/// quantized inference, and clean-room formant WAV synthesis.
pub fn run_synthetic_self_test() -> SelfTestReport {
    let start = Instant::now();

    let (v0_model, v0_tok) = build_synthetic_v0_model();
    let v0_req = GenerationRequest {
        prompt: "hi".to_owned(),
        steps: 8,
        temperature: 0.0,
        top_p: 0.9,
        seed: 42,
    };
    let v0_res = v0_model.clone_runner().and_then(|mut r| r.generate(&v0_tok, &v0_req));
    let (v0_ok, v0_tokens, v0_text) = match v0_res {
        Ok(res) => (
            res.tokens_generated > 0 && res.text.is_ascii() && !res.text.is_empty(),
            res.tokens_generated,
            res.text,
        ),
        Err(_) => (false, 0, String::new()),
    };

    let (q8_model, q8_tok) = build_synthetic_q8_model();
    let q8_res = q8_model.clone_runner().and_then(|mut r| r.generate(&q8_tok, &v0_req));
    let (q8_ok, q8_tokens) = match q8_res {
        Ok(res) => (res.tokens_generated > 0 && !res.text.is_empty(), res.tokens_generated),
        Err(_) => (false, 0),
    };

    let profile = VoicePreset::ClearCounter.profile();
    let wav = synthesize_wav("Order 12 ready at online counter", &profile);
    let wav_ok = wav.wav_bytes.len() > 44
        && &wav.wav_bytes[0..4] == b"RIFF"
        && &wav.wav_bytes[8..12] == b"WAVE"
        && wav.rms_energy > 0.01;

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let ok = v0_ok && q8_ok && wav_ok;
    SelfTestReport {
        ok,
        v0_ok,
        q8_0_ok: q8_ok,
        wav_ok,
        v0_tokens_generated: v0_tokens,
        q8_0_tokens_generated: q8_tokens,
        wav_bytes: wav.wav_bytes.len(),
        wav_duration_ms: wav.duration_ms,
        wav_rms_energy: wav.rms_energy,
        elapsed_ms,
        sample_output: v0_text,
        detail: if ok {
            "Synthetic v0 fp32, v2 Q8_0, and 22050 Hz PCM WAV checks passed.".to_owned()
        } else {
            format!("Self-test failure: v0_ok={v0_ok}, q8_0_ok={q8_ok}, wav_ok={wav_ok}")
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_self_test_passes_all_engines() {
        let rep = run_synthetic_self_test();
        assert!(rep.ok, "{}", rep.detail);
        assert!(rep.v0_ok);
        assert!(rep.q8_0_ok);
        assert!(rep.wav_ok);
        assert!(rep.wav_bytes > 44);
    }

    #[test]
    fn safe_path_rejects_traversal_and_absolute_paths() {
        let dir = std::env::temp_dir();
        assert!(resolve_safe_model_path(&dir, "../etc/passwd").is_err());
        assert!(resolve_safe_model_path(&dir, "/etc/passwd").is_err());
        assert!(resolve_safe_model_path(&dir, "").is_err());
        assert!(resolve_safe_model_path(&dir, "sub/../../x.bin").is_err());
        assert!(resolve_safe_model_path(&dir, "bad\0name.bin").is_err());
    }

    #[test]
    fn stories260k_matches_golden_greedy_output_when_present() {
        let env_dir = std::env::var("MICRO_LLM_DATA_DIR").ok();
        let bundled = Path::new("../../assets/micro-llm");
        let fallback = Path::new("../../../micro-llm/esp32-llm/data");
        let base = env_dir
            .as_deref()
            .map(Path::new)
            .or_else(|| bundled.is_dir().then_some(bundled))
            .unwrap_or(fallback);
        let model_path = base.join("stories260K.bin");
        let tok_path = base.join("tok512_stories.bin");
        if !model_path.is_file() || !tok_path.is_file() {
            return;
        }
        let mut model = Transformer::load_from_file(&model_path, DEFAULT_MAX_MODEL_BYTES)
            .expect("load stories260K.bin");
        let summary = model.summary();
        assert_eq!(summary.format, ModelFormat::Fp32V0);
        assert_eq!(summary.config.dim, 64);
        assert_eq!(summary.config.n_layers, 5);
        assert_eq!(summary.config.vocab_size, 512);
        let tok = Tokenizer::load_from_file(&tok_path, summary.config.vocab_size)
            .expect("load tok512_stories.bin");
        let res = model
            .generate(
                &tok,
                &GenerationRequest {
                    prompt: STORIES260K_GOLDEN_PROMPT.to_owned(),
                    steps: STORIES260K_GOLDEN_STEPS,
                    temperature: 0.0,
                    top_p: 0.9,
                    seed: 1,
                },
            )
            .expect("generate golden");
        assert_eq!(res.text, STORIES260K_GOLDEN_OUTPUT);
        assert!(res.tok_per_sec > 1.0);
    }

    #[test]
    fn embedded_default_model_and_32k_tok_work_without_disk() {
        let (mut model, tok, summary) =
            load_embedded_default_model().expect("load embedded default model");
        assert_eq!(summary.format, ModelFormat::Fp32V0);
        let res = model
            .generate(
                &tok,
                &GenerationRequest {
                    prompt: STORIES260K_GOLDEN_PROMPT.to_owned(),
                    steps: STORIES260K_GOLDEN_STEPS,
                    temperature: 0.0,
                    top_p: 0.9,
                    seed: 1,
                },
            )
            .expect("generate from embedded default");
        assert_eq!(res.text, STORIES260K_GOLDEN_OUTPUT);

        let tok32 = Tokenizer::from_bytes(EMBEDDED_LLAMA2_32K_TOK_BYTES, 32_000)
            .expect("load embedded 32k tokenizer");
        let ids = tok32.encode("Once upon a time", true, false);
        assert!(!ids.is_empty());
        assert_eq!(ids[0], 1);
    }

    #[test]
    fn llama2_32k_tokenizer_loads_when_bundled() {
        let tok_path = Path::new("../../assets/micro-llm/tokenizer.bin");
        if !tok_path.is_file() {
            return;
        }
        let tok = Tokenizer::load_from_file(tok_path, 32_000)
            .expect("load bundled 32k llama2.c tokenizer.bin");
        let ids = tok.encode("Once upon a time", true, false);
        assert!(!ids.is_empty());
        assert_eq!(ids[0], 1); // BOS
    }
}
