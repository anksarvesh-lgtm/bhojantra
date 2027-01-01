//! Clean-room pure-Rust Llama-2 compatible Transformer inference engine
//! supporting legacy `v0` (fp32) and `v2` (`Q8_0` group-quantized int8) binary
//! checkpoints plus SentencePiece `tokenizer.bin` vocabularies.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::Instant;

/// Magic number for `llama2.c` versioned checkpoints (`"ak42"` LE).
pub const CHECKPOINT_MAGIC_V2: u32 = 0x616b_3432;
pub const CHECKPOINT_HEADER_BYTES_V2: usize = 256;
pub const DEFAULT_MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_STEPS: usize = 256;
const ROPE_THETA: f32 = 10_000.0;
const RMS_EPS: f32 = 1e-5;
const Q_MAX: f32 = 127.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    Fp32V0,
    Q8_0V2,
}

impl ModelFormat {
    pub fn label(self) -> &'static str {
        match self {
            ModelFormat::Fp32V0 => "v0 (FP32)",
            ModelFormat::Q8_0V2 => "v2 (Q8_0 int8)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub dim: usize,
    pub hidden_dim: usize,
    pub n_layers: usize,
    pub n_heads: usize,
    pub n_kv_heads: usize,
    pub vocab_size: usize,
    pub seq_len: usize,
    pub shared_weights: bool,
    pub group_size: usize,
}

impl ModelConfig {
    pub fn head_size(&self) -> usize {
        self.dim / self.n_heads
    }

    pub fn kv_dim(&self) -> usize {
        (self.dim * self.n_kv_heads) / self.n_heads
    }

    pub fn approx_params(&self) -> u64 {
        let dim = self.dim as u64;
        let hd = self.hidden_dim as u64;
        let layers = self.n_layers as u64;
        let vocab = self.vocab_size as u64;
        let kv = self.kv_dim() as u64;
        let embed = vocab * dim;
        let per_layer = 2 * dim + dim * dim + 2 * dim * kv + dim * dim + 3 * dim * hd;
        let cls = if self.shared_weights { 0 } else { embed };
        embed + layers * per_layer + dim + cls
    }

    fn validate(&self, format: ModelFormat) -> Result<(), String> {
        if self.dim == 0 || self.hidden_dim == 0 || self.n_layers == 0 {
            return Err("Model dimensions/layers must be non-zero".to_owned());
        }
        if self.n_heads == 0 || self.n_kv_heads == 0 || self.vocab_size < 4 || self.seq_len == 0 {
            return Err("Invalid heads, vocab_size, or seq_len in checkpoint".to_owned());
        }
        if self.dim % self.n_heads != 0 {
            return Err("dim must be divisible by n_heads".to_owned());
        }
        if self.n_heads % self.n_kv_heads != 0 {
            return Err("n_heads must be divisible by n_kv_heads".to_owned());
        }
        if self.head_size() % 2 != 0 {
            return Err("head_size must be even for RoPE rotation".to_owned());
        }
        if self.dim > 4096 || self.hidden_dim > 16384 || self.n_layers > 64 || self.vocab_size > 128_000 || self.seq_len > 8192 {
            return Err("Checkpoint dimensions exceed embedded safety limits".to_owned());
        }
        if format == ModelFormat::Q8_0V2 {
            if self.group_size == 0 || self.dim % self.group_size != 0 || self.hidden_dim % self.group_size != 0 {
                return Err("Q8_0 group_size must be non-zero and divide dim/hidden_dim".to_owned());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSummary {
    pub format: ModelFormat,
    pub format_label: String,
    pub config: ModelConfig,
    pub approx_params: u64,
    pub weight_bytes: usize,
    pub kv_cache_fp32_bytes: usize,
    pub source_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerationRequest {
    pub prompt: String,
    pub steps: usize,
    pub temperature: f32,
    pub top_p: f32,
    pub seed: u64,
}

impl Default for GenerationRequest {
    fn default() -> Self {
        Self {
            prompt: "Once upon a time".to_owned(),
            steps: 48,
            temperature: 0.0,
            top_p: 0.9,
            seed: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerationResult {
    pub text: String,
    pub prompt_tokens: usize,
    pub tokens_generated: usize,
    pub elapsed_ms: f64,
    pub tok_per_sec: f64,
    pub truncated: bool,
    pub stopped_on_delimiter: bool,
    pub model_format: ModelFormat,
}

#[derive(Debug, Clone)]
struct QTensor {
    q: Vec<i8>,
    s: Vec<f32>,
}

impl QTensor {
    fn dequantize(&self, gs: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; self.q.len()];
        for (i, &qv) in self.q.iter().enumerate() {
            out[i] = qv as f32 * self.s[i / gs];
        }
        out
    }

    fn quantize_from(x: &[f32], gs: usize) -> Self {
        assert_eq!(x.len() % gs, 0);
        let groups = x.len() / gs;
        let mut q = vec![0i8; x.len()];
        let mut s = vec![0.0f32; groups];
        for g in 0..groups {
            let start = g * gs;
            let mut wmax = 0.0f32;
            for &v in &x[start..start + gs] {
                let a = v.abs();
                if a > wmax {
                    wmax = a;
                }
            }
            let scale = if wmax > 0.0 { wmax / Q_MAX } else { 0.0 };
            s[g] = scale;
            if scale > 0.0 {
                for i in 0..gs {
                    let qv = (x[start + i] / scale).round().clamp(-127.0, 127.0);
                    q[start + i] = qv as i8;
                }
            }
        }
        Self { q, s }
    }
}

#[derive(Debug, Clone)]
enum Weights {
    Fp32 {
        token_embedding: Vec<f32>,
        rms_att: Vec<f32>,
        wq: Vec<f32>,
        wk: Vec<f32>,
        wv: Vec<f32>,
        wo: Vec<f32>,
        rms_ffn: Vec<f32>,
        w1: Vec<f32>,
        w2: Vec<f32>,
        w3: Vec<f32>,
        rms_final: Vec<f32>,
        wcls: Option<Vec<f32>>,
    },
    Q8_0 {
        group_size: usize,
        q_tokens: QTensor,
        token_embedding: Vec<f32>,
        rms_att: Vec<f32>,
        rms_ffn: Vec<f32>,
        rms_final: Vec<f32>,
        wq: Vec<QTensor>,
        wk: Vec<QTensor>,
        wv: Vec<QTensor>,
        wo: Vec<QTensor>,
        w1: Vec<QTensor>,
        w2: Vec<QTensor>,
        w3: Vec<QTensor>,
        wcls: Option<QTensor>,
    },
}

#[derive(Debug, Clone)]
struct RunState {
    x: Vec<f32>,
    xb: Vec<f32>,
    xb2: Vec<f32>,
    hb: Vec<f32>,
    hb2: Vec<f32>,
    q: Vec<f32>,
    k: Vec<f32>,
    v: Vec<f32>,
    att: Vec<f32>,
    logits: Vec<f32>,
    key_cache: Vec<f32>,
    value_cache: Vec<f32>,
    xq_q: Vec<i8>,
    xq_s: Vec<f32>,
    hq_q: Vec<i8>,
    hq_s: Vec<f32>,
}

impl RunState {
    fn new(cfg: &ModelConfig) -> Self {
        let kv_dim = cfg.kv_dim();
        let gs = cfg.group_size.max(1);
        Self {
            x: vec![0.0; cfg.dim],
            xb: vec![0.0; cfg.dim],
            xb2: vec![0.0; cfg.dim],
            hb: vec![0.0; cfg.hidden_dim],
            hb2: vec![0.0; cfg.hidden_dim],
            q: vec![0.0; cfg.dim],
            k: vec![0.0; kv_dim],
            v: vec![0.0; kv_dim],
            att: vec![0.0; cfg.n_heads * cfg.seq_len],
            logits: vec![0.0; cfg.vocab_size],
            key_cache: vec![0.0; cfg.n_layers * cfg.seq_len * kv_dim],
            value_cache: vec![0.0; cfg.n_layers * cfg.seq_len * kv_dim],
            xq_q: vec![0; cfg.dim],
            xq_s: vec![0.0; (cfg.dim + gs - 1) / gs],
            hq_q: vec![0; cfg.hidden_dim],
            hq_s: vec![0.0; (cfg.hidden_dim + gs - 1) / gs],
        }
    }

    fn reset_cache(&mut self) {
        self.key_cache.fill(0.0);
        self.value_cache.fill(0.0);
    }
}

/// Loaded Transformer model ready for pure-Rust inference.
#[derive(Debug, Clone)]
pub struct Transformer {
    config: ModelConfig,
    format: ModelFormat,
    weights: Weights,
    state: RunState,
    weight_bytes: usize,
    source_label: String,
}

impl Transformer {
    pub fn load_from_file(path: &Path, max_bytes: u64) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|e| format!("Cannot stat checkpoint: {e}"))?;
        if meta.len() > max_bytes {
            return Err(format!(
                "Checkpoint size {} exceeds safety cap {} bytes",
                meta.len(),
                max_bytes
            ));
        }
        let bytes = fs::read(path).map_err(|e| format!("Cannot read checkpoint: {e}"))?;
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("checkpoint.bin")
            .to_owned();
        Self::from_bytes(&bytes, label)
    }

    pub fn from_bytes(bytes: &[u8], source_label: String) -> Result<Self, String> {
        if bytes.len() < 28 {
            return Err("Checkpoint too short for header".to_owned());
        }
        let magic = read_u32_le(bytes, 0)?;
        if magic == CHECKPOINT_MAGIC_V2 {
            Self::parse_v2_q8_0(bytes, source_label)
        } else {
            Self::parse_v0_fp32(bytes, source_label)
        }
    }

    fn parse_v0_fp32(bytes: &[u8], source_label: String) -> Result<Self, String> {
        let dim = read_i32_le(bytes, 0)?;
        let hidden_dim = read_i32_le(bytes, 4)?;
        let n_layers = read_i32_le(bytes, 8)?;
        let n_heads = read_i32_le(bytes, 12)?;
        let n_kv_heads = read_i32_le(bytes, 16)?;
        let raw_vocab = read_i32_le(bytes, 20)?;
        let seq_len = read_i32_le(bytes, 24)?;
        if dim <= 0 || hidden_dim <= 0 || n_layers <= 0 || n_heads <= 0 || n_kv_heads <= 0 || raw_vocab == 0 || seq_len <= 0 {
            return Err("Invalid negative/zero header field in v0 checkpoint".to_owned());
        }
        let shared_weights = raw_vocab > 0;
        let config = ModelConfig {
            dim: dim as usize,
            hidden_dim: hidden_dim as usize,
            n_layers: n_layers as usize,
            n_heads: n_heads as usize,
            n_kv_heads: n_kv_heads as usize,
            vocab_size: raw_vocab.unsigned_abs() as usize,
            seq_len: seq_len as usize,
            shared_weights,
            group_size: 0,
        };
        config.validate(ModelFormat::Fp32V0)?;

        let mut cur = 28usize;
        let take_f32 = |cur: &mut usize, count: usize| -> Result<Vec<f32>, String> {
            let need = count
                .checked_mul(4)
                .ok_or_else(|| "Checkpoint tensor size overflow".to_owned())?;
            let end = cur
                .checked_add(need)
                .ok_or_else(|| "Checkpoint offset overflow".to_owned())?;
            if end > bytes.len() {
                return Err(format!(
                    "Truncated v0 checkpoint (need {end} bytes, have {})",
                    bytes.len()
                ));
            }
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let off = *cur + i * 4;
                out.push(f32::from_le_bytes([
                    bytes[off],
                    bytes[off + 1],
                    bytes[off + 2],
                    bytes[off + 3],
                ]));
            }
            *cur = end;
            Ok(out)
        };

        let kv_dim = config.kv_dim();
        let l = config.n_layers;
        let d = config.dim;
        let hd = config.hidden_dim;
        let v = config.vocab_size;

        let token_embedding = take_f32(&mut cur, v * d)?;
        let rms_att = take_f32(&mut cur, l * d)?;
        let wq = take_f32(&mut cur, l * d * d)?;
        let wk = take_f32(&mut cur, l * d * kv_dim)?;
        let wv = take_f32(&mut cur, l * d * kv_dim)?;
        let wo = take_f32(&mut cur, l * d * d)?;
        let rms_ffn = take_f32(&mut cur, l * d)?;
        let w1 = take_f32(&mut cur, l * d * hd)?;
        let w2 = take_f32(&mut cur, l * hd * d)?;
        let w3 = take_f32(&mut cur, l * d * hd)?;
        let rms_final = take_f32(&mut cur, d)?;
        // Legacy RoPE frequency tables (computed dynamically now, skipped in file).
        let skip_rope = config.seq_len * config.head_size();
        let rope_bytes = skip_rope
            .checked_mul(4)
            .ok_or_else(|| "RoPE table overflow".to_owned())?;
        cur = cur.saturating_add(rope_bytes);
        let wcls = if shared_weights {
            None
        } else {
            Some(take_f32(&mut cur, d * v)?)
        };

        let state = RunState::new(&config);
        Ok(Self {
            config,
            format: ModelFormat::Fp32V0,
            weights: Weights::Fp32 {
                token_embedding,
                rms_att,
                wq,
                wk,
                wv,
                wo,
                rms_ffn,
                w1,
                w2,
                w3,
                rms_final,
                wcls,
            },
            state,
            weight_bytes: bytes.len().saturating_sub(28),
            source_label,
        })
    }

    fn parse_v2_q8_0(bytes: &[u8], source_label: String) -> Result<Self, String> {
        if bytes.len() < CHECKPOINT_HEADER_BYTES_V2 {
            return Err("Truncated v2 checkpoint header".to_owned());
        }
        let version = read_i32_le(bytes, 4)?;
        if version != 2 {
            return Err(format!("Unsupported checkpoint version {version}; expected 2"));
        }
        let dim = read_i32_le(bytes, 8)?;
        let hidden_dim = read_i32_le(bytes, 12)?;
        let n_layers = read_i32_le(bytes, 16)?;
        let n_heads = read_i32_le(bytes, 20)?;
        let n_kv_heads = read_i32_le(bytes, 24)?;
        let vocab_size = read_i32_le(bytes, 28)?;
        let seq_len = read_i32_le(bytes, 32)?;
        let shared_classifier = bytes[36] != 0;
        let group_size = read_i32_le(bytes, 37)?;
        if dim <= 0 || hidden_dim <= 0 || n_layers <= 0 || n_heads <= 0 || n_kv_heads <= 0 || vocab_size <= 0 || seq_len <= 0 || group_size <= 0 {
            return Err("Invalid negative/zero header field in v2 Q8_0 checkpoint".to_owned());
        }
        let gs = group_size as usize;
        let config = ModelConfig {
            dim: dim as usize,
            hidden_dim: hidden_dim as usize,
            n_layers: n_layers as usize,
            n_heads: n_heads as usize,
            n_kv_heads: n_kv_heads as usize,
            vocab_size: vocab_size as usize,
            seq_len: seq_len as usize,
            shared_weights: shared_classifier,
            group_size: gs,
        };
        config.validate(ModelFormat::Q8_0V2)?;

        let mut cur = CHECKPOINT_HEADER_BYTES_V2;
        let take_f32 = |cur: &mut usize, count: usize| -> Result<Vec<f32>, String> {
            let need = count.checked_mul(4).ok_or_else(|| "f32 overflow".to_owned())?;
            let end = cur.checked_add(need).ok_or_else(|| "offset overflow".to_owned())?;
            if end > bytes.len() {
                return Err(format!("Truncated v2 checkpoint at f32 block ({end}/{})", bytes.len()));
            }
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let off = *cur + i * 4;
                out.push(f32::from_le_bytes([
                    bytes[off],
                    bytes[off + 1],
                    bytes[off + 2],
                    bytes[off + 3],
                ]));
            }
            *cur = end;
            Ok(out)
        };
        let take_qt = |cur: &mut usize, size_each: usize| -> Result<QTensor, String> {
            if size_each % gs != 0 {
                return Err(format!("Tensor size {size_each} not divisible by group_size {gs}"));
            }
            let q_end = cur.checked_add(size_each).ok_or_else(|| "q overflow".to_owned())?;
            if q_end > bytes.len() {
                return Err("Truncated v2 checkpoint in quantized weights".to_owned());
            }
            let q = bytes[*cur..q_end].iter().map(|&b| b as i8).collect();
            *cur = q_end;
            let s = take_f32(cur, size_each / gs)?;
            Ok(QTensor { q, s })
        };
        let take_qts = |cur: &mut usize, n: usize, size_each: usize| -> Result<Vec<QTensor>, String> {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(take_qt(cur, size_each)?);
            }
            Ok(v)
        };

        let l = config.n_layers;
        let d = config.dim;
        let hd = config.hidden_dim;
        let v = config.vocab_size;
        let kv_dim = config.kv_dim();

        let rms_att = take_f32(&mut cur, l * d)?;
        let rms_ffn = take_f32(&mut cur, l * d)?;
        let rms_final = take_f32(&mut cur, d)?;

        let q_tokens = take_qt(&mut cur, v * d)?;
        let token_embedding = q_tokens.dequantize(gs);
        let wq = take_qts(&mut cur, l, d * d)?;
        let wk = take_qts(&mut cur, l, d * kv_dim)?;
        let wv = take_qts(&mut cur, l, d * kv_dim)?;
        let wo = take_qts(&mut cur, l, d * d)?;
        let w1 = take_qts(&mut cur, l, d * hd)?;
        let w2 = take_qts(&mut cur, l, hd * d)?;
        let w3 = take_qts(&mut cur, l, d * hd)?;
        let wcls = if shared_classifier {
            None
        } else {
            Some(take_qt(&mut cur, d * v)?)
        };

        let state = RunState::new(&config);
        Ok(Self {
            config,
            format: ModelFormat::Q8_0V2,
            weights: Weights::Q8_0 {
                group_size: gs,
                q_tokens,
                token_embedding,
                rms_att,
                rms_ffn,
                rms_final,
                wq,
                wk,
                wv,
                wo,
                w1,
                w2,
                w3,
                wcls,
            },
            state,
            weight_bytes: bytes.len().saturating_sub(CHECKPOINT_HEADER_BYTES_V2),
            source_label,
        })
    }

    pub fn clone_runner(&self) -> Result<Self, String> {
        let mut cloned = self.clone();
        cloned.state.reset_cache();
        Ok(cloned)
    }

    pub fn summary(&self) -> ModelSummary {
        let kv_cache_fp32_bytes =
            2 * self.config.n_layers * self.config.seq_len * self.config.kv_dim() * 4;
        ModelSummary {
            format: self.format,
            format_label: self.format.label().to_owned(),
            config: self.config,
            approx_params: self.config.approx_params(),
            weight_bytes: self.weight_bytes,
            kv_cache_fp32_bytes,
            source_label: self.source_label.clone(),
        }
    }

    pub fn config(&self) -> &ModelConfig {
        &self.config
    }

    pub fn forward(&mut self, token: usize, pos: usize) -> Result<&[f32], String> {
        if token >= self.config.vocab_size {
            return Err(format!("Token id {token} out of vocab range {}", self.config.vocab_size));
        }
        if pos >= self.config.seq_len {
            return Err(format!("Position {pos} exceeds seq_len {}", self.config.seq_len));
        }
        let p = self.config;
        let dim = p.dim;
        let kv_dim = p.kv_dim();
        let kv_mul = p.n_heads / p.n_kv_heads;
        let hidden_dim = p.hidden_dim;
        let head_size = p.head_size();
        let s = &mut self.state;

        match &self.weights {
            Weights::Fp32 {
                token_embedding,
                rms_att,
                wq,
                wk,
                wv,
                wo,
                rms_ffn,
                w1,
                w2,
                w3,
                rms_final,
                wcls,
            } => {
                s.x.copy_from_slice(&token_embedding[token * dim..(token + 1) * dim]);
                for l in 0..p.n_layers {
                    rmsnorm(&mut s.xb, &s.x, &rms_att[l * dim..(l + 1) * dim]);
                    let loff = l * p.seq_len * kv_dim;
                    matmul(&mut s.q, &s.xb, &wq[l * dim * dim..(l + 1) * dim * dim], dim, dim);
                    matmul(&mut s.k, &s.xb, &wk[l * dim * kv_dim..(l + 1) * dim * kv_dim], dim, kv_dim);
                    matmul(&mut s.v, &s.xb, &wv[l * dim * kv_dim..(l + 1) * dim * kv_dim], dim, kv_dim);

                    apply_rope(&mut s.q, &mut s.k, pos, dim, kv_dim, head_size);
                    s.key_cache[loff + pos * kv_dim..loff + (pos + 1) * kv_dim]
                        .copy_from_slice(&s.k);
                    s.value_cache[loff + pos * kv_dim..loff + (pos + 1) * kv_dim]
                        .copy_from_slice(&s.v);

                    attend(s, l, pos, p.n_heads, p.seq_len, kv_dim, kv_mul, head_size);

                    matmul(&mut s.xb2, &s.xb, &wo[l * dim * dim..(l + 1) * dim * dim], dim, dim);
                    for i in 0..dim {
                        s.x[i] += s.xb2[i];
                    }

                    rmsnorm(&mut s.xb, &s.x, &rms_ffn[l * dim..(l + 1) * dim]);
                    matmul(&mut s.hb, &s.xb, &w1[l * dim * hidden_dim..(l + 1) * dim * hidden_dim], dim, hidden_dim);
                    matmul(&mut s.hb2, &s.xb, &w3[l * dim * hidden_dim..(l + 1) * dim * hidden_dim], dim, hidden_dim);
                    swiglu(&mut s.hb, &s.hb2);
                    matmul(&mut s.xb, &s.hb, &w2[l * hidden_dim * dim..(l + 1) * hidden_dim * dim], hidden_dim, dim);
                    for i in 0..dim {
                        s.x[i] += s.xb[i];
                    }
                }
                let x_copy = s.x.clone();
                rmsnorm(&mut s.x, &x_copy, rms_final);
                let cls = wcls.as_deref().unwrap_or(token_embedding.as_slice());
                matmul(&mut s.logits, &s.x, cls, dim, p.vocab_size);
            }
            Weights::Q8_0 {
                group_size,
                q_tokens,
                token_embedding,
                rms_att,
                rms_ffn,
                rms_final,
                wq,
                wk,
                wv,
                wo,
                w1,
                w2,
                w3,
                wcls,
            } => {
                let gs = *group_size;
                s.x.copy_from_slice(&token_embedding[token * dim..(token + 1) * dim]);
                for l in 0..p.n_layers {
                    rmsnorm(&mut s.xb, &s.x, &rms_att[l * dim..(l + 1) * dim]);
                    quantize_into(&s.xb, gs, &mut s.xq_q, &mut s.xq_s);
                    let loff = l * p.seq_len * kv_dim;
                    matmul_q8(&mut s.q, &s.xq_q, &s.xq_s, &wq[l], dim, dim, gs);
                    matmul_q8(&mut s.k, &s.xq_q, &s.xq_s, &wk[l], dim, kv_dim, gs);
                    matmul_q8(&mut s.v, &s.xq_q, &s.xq_s, &wv[l], dim, kv_dim, gs);

                    apply_rope(&mut s.q, &mut s.k, pos, dim, kv_dim, head_size);
                    s.key_cache[loff + pos * kv_dim..loff + (pos + 1) * kv_dim]
                        .copy_from_slice(&s.k);
                    s.value_cache[loff + pos * kv_dim..loff + (pos + 1) * kv_dim]
                        .copy_from_slice(&s.v);

                    attend(s, l, pos, p.n_heads, p.seq_len, kv_dim, kv_mul, head_size);

                    quantize_into(&s.xb, gs, &mut s.xq_q, &mut s.xq_s);
                    matmul_q8(&mut s.xb2, &s.xq_q, &s.xq_s, &wo[l], dim, dim, gs);
                    for i in 0..dim {
                        s.x[i] += s.xb2[i];
                    }

                    rmsnorm(&mut s.xb, &s.x, &rms_ffn[l * dim..(l + 1) * dim]);
                    quantize_into(&s.xb, gs, &mut s.xq_q, &mut s.xq_s);
                    matmul_q8(&mut s.hb, &s.xq_q, &s.xq_s, &w1[l], dim, hidden_dim, gs);
                    matmul_q8(&mut s.hb2, &s.xq_q, &s.xq_s, &w3[l], dim, hidden_dim, gs);
                    swiglu(&mut s.hb, &s.hb2);
                    quantize_into(&s.hb, gs, &mut s.hq_q, &mut s.hq_s);
                    matmul_q8(&mut s.xb, &s.hq_q, &s.hq_s, &w2[l], hidden_dim, dim, gs);
                    for i in 0..dim {
                        s.x[i] += s.xb[i];
                    }
                }
                let x_copy = s.x.clone();
                rmsnorm(&mut s.x, &x_copy, rms_final);
                quantize_into(&s.x, gs, &mut s.xq_q, &mut s.xq_s);
                let cls = wcls.as_ref().unwrap_or(q_tokens);
                matmul_q8(&mut s.logits, &s.xq_q, &s.xq_s, cls, dim, p.vocab_size, gs);
            }
        }
        Ok(&self.state.logits)
    }

    /// Generates text autoregressively from `req.prompt`.
    pub fn generate(
        &mut self,
        tokenizer: &Tokenizer,
        req: &GenerationRequest,
    ) -> Result<GenerationResult, String> {
        if tokenizer.vocab_size() != self.config.vocab_size {
            return Err(format!(
                "Tokenizer vocab ({}) does not match model vocab ({})",
                tokenizer.vocab_size(),
                self.config.vocab_size
            ));
        }
        self.state.reset_cache();
        let max_allowed = self.config.seq_len.min(DEFAULT_MAX_STEPS);
        let steps = if req.steps == 0 {
            max_allowed
        } else {
            req.steps.min(max_allowed)
        };
        let prompt_tokens = tokenizer.encode(&req.prompt, true, false);
        if prompt_tokens.is_empty() {
            return Err("Encoded prompt produced zero tokens".to_owned());
        }
        let temperature = req.temperature.clamp(0.0, 2.0);
        let top_p = req.top_p.clamp(0.0, 1.0);
        let mut rng_state = if req.seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { req.seed };

        let start = Instant::now();
        let mut out_bytes: Vec<u8> = Vec::with_capacity(steps * 4);
        let mut token = prompt_tokens[0];
        let mut generated = 0usize;
        let mut stopped_on_delimiter = false;

        for pos in 0..steps {
            let logits_slice = self.forward(token, pos)?;
            let next = if pos + 1 < prompt_tokens.len() {
                prompt_tokens[pos + 1]
            } else {
                sample_token(logits_slice, temperature, top_p, &mut rng_state)
            };
            generated = pos + 1;
            if next == 1 && pos + 1 >= prompt_tokens.len() {
                stopped_on_delimiter = true;
                break;
            }
            let piece_bytes = tokenizer.decode_bytes(token, next);
            out_bytes.extend_from_slice(&piece_bytes);
            token = next;
        }

        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        let tok_per_sec = if elapsed_ms > 0.0 && generated > 1 {
            (generated - 1) as f64 / (elapsed_ms / 1000.0)
        } else {
            0.0
        };
        let text = String::from_utf8_lossy(&out_bytes).into_owned();
        Ok(GenerationResult {
            text,
            prompt_tokens: prompt_tokens.len(),
            tokens_generated: generated,
            elapsed_ms,
            tok_per_sec,
            truncated: !stopped_on_delimiter && generated >= steps,
            stopped_on_delimiter,
            model_format: self.format,
        })
    }
}

/// SentencePiece BPE binary tokenizer (`tokenizer.bin`).
#[derive(Debug, Clone)]
pub struct Tokenizer {
    vocab: Vec<String>,
    scores: Vec<f32>,
    lookup: std::collections::HashMap<String, usize>,
    max_token_length: usize,
}

impl Tokenizer {
    pub fn load_from_file(path: &Path, vocab_size: usize) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("Cannot read tokenizer: {e}"))?;
        Self::from_bytes(&bytes, vocab_size)
    }

    pub fn from_bytes(bytes: &[u8], vocab_size: usize) -> Result<Self, String> {
        if bytes.len() < 4 {
            return Err("Tokenizer file too short".to_owned());
        }
        let max_token_length = read_u32_le(bytes, 0)? as usize;
        let mut cur = 4usize;
        let mut vocab = Vec::with_capacity(vocab_size);
        let mut scores = Vec::with_capacity(vocab_size);
        let mut lookup = std::collections::HashMap::with_capacity(vocab_size);

        for id in 0..vocab_size {
            if cur + 8 > bytes.len() {
                return Err(format!("Truncated tokenizer at token {id}"));
            }
            let score = f32::from_le_bytes([
                bytes[cur],
                bytes[cur + 1],
                bytes[cur + 2],
                bytes[cur + 3],
            ]);
            cur += 4;
            let len = read_u32_le(bytes, cur)? as usize;
            cur += 4;
            if len > 4096 || cur + len > bytes.len() {
                return Err(format!("Invalid token length {len} at id {id}"));
            }
            let s = String::from_utf8_lossy(&bytes[cur..cur + len]).into_owned();
            cur += len;
            lookup.entry(s.clone()).or_insert(id);
            vocab.push(s);
            scores.push(score);
        }

        Ok(Self {
            vocab,
            scores,
            lookup,
            max_token_length,
        })
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    pub fn max_token_length(&self) -> usize {
        self.max_token_length
    }

    pub fn encode(&self, text: &str, bos: bool, eos: bool) -> Vec<usize> {
        let mut tokens = Vec::with_capacity(text.len() + 2);
        if bos {
            tokens.push(1);
        }
        if !text.is_empty() {
            if let Some(&dummy_prefix) = self.lookup.get(" ") {
                tokens.push(dummy_prefix);
            }
        }
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let lead = bytes[i];
            let mut end = i + 1;
            while end < bytes.len() && (bytes[end] & 0xC0) == 0x80 && end - i < 4 {
                end += 1;
            }
            let slice = std::str::from_utf8(&bytes[i..end]).ok();
            if let Some(ch_str) = slice {
                if let Some(&id) = self.lookup.get(ch_str) {
                    tokens.push(id);
                    i = end;
                    continue;
                }
            }
            for &b in &bytes[i..end] {
                let fallback = (b as usize) + 3;
                if fallback < self.vocab.len() {
                    tokens.push(fallback);
                } else if !self.vocab.is_empty() {
                    tokens.push(0);
                }
            }
            let _ = lead;
            i = end;
        }

        // Iteratively merge the highest-scoring adjacent pair present in vocab.
        loop {
            let mut best_score = f32::NEG_INFINITY;
            let mut best_id: Option<usize> = None;
            let mut best_idx = 0usize;
            for idx in 0..tokens.len().saturating_sub(1) {
                let merged = format!("{}{}", self.vocab[tokens[idx]], self.vocab[tokens[idx + 1]]);
                if let Some(&id) = self.lookup.get(&merged) {
                    if self.scores[id] > best_score {
                        best_score = self.scores[id];
                        best_id = Some(id);
                        best_idx = idx;
                    }
                }
            }
            if let Some(id) = best_id {
                tokens[best_idx] = id;
                tokens.remove(best_idx + 1);
            } else {
                break;
            }
        }

        if eos {
            tokens.push(2);
        }
        tokens
    }

    pub fn decode_bytes(&self, prev_token: usize, token: usize) -> Vec<u8> {
        let Some(mut piece) = self.vocab.get(token).map(String::as_str) else {
            return Vec::new();
        };
        if prev_token == 1 {
            if let Some(stripped) = piece.strip_prefix(' ') {
                piece = stripped;
            }
        }
        if piece.len() == 6 && piece.starts_with("<0x") && piece.ends_with('>') {
            if let Ok(b) = u8::from_str_radix(&piece[3..5], 16) {
                return if b.is_ascii_graphic() || b.is_ascii_whitespace() {
                    vec![b]
                } else {
                    Vec::new()
                };
            }
        }
        piece.as_bytes().to_vec()
    }
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32, String> {
    if off + 4 > bytes.len() {
        return Err("Unexpected EOF reading u32".to_owned());
    }
    Ok(u32::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
    ]))
}

fn read_i32_le(bytes: &[u8], off: usize) -> Result<i32, String> {
    Ok(read_u32_le(bytes, off)? as i32)
}

fn rmsnorm(out: &mut [f32], x: &[f32], weight: &[f32]) {
    let mut ss = 0.0f32;
    for &v in x {
        ss += v * v;
    }
    ss = ss / (x.len() as f32) + RMS_EPS;
    let inv = 1.0f32 / ss.sqrt();
    for i in 0..x.len() {
        out[i] = weight[i] * (inv * x[i]);
    }
}

fn softmax(x: &mut [f32]) {
    if x.is_empty() {
        return;
    }
    let mut max_val = x[0];
    for &v in &x[1..] {
        if v > max_val {
            max_val = v;
        }
    }
    let mut sum = 0.0f32;
    for v in x.iter_mut() {
        *v = (*v - max_val).exp();
        sum += *v;
    }
    if sum > 0.0 {
        for v in x.iter_mut() {
            *v /= sum;
        }
    }
}

fn matmul(out: &mut [f32], x: &[f32], w: &[f32], n: usize, d: usize) {
    for i in 0..d {
        let row = &w[i * n..(i + 1) * n];
        let mut acc = 0.0f32;
        for j in 0..n {
            acc += row[j] * x[j];
        }
        out[i] = acc;
    }
}

fn quantize_into(x: &[f32], gs: usize, out_q: &mut [i8], out_s: &mut [f32]) {
    let groups = x.len() / gs;
    for g in 0..groups {
        let start = g * gs;
        let mut wmax = 0.0f32;
        for &v in &x[start..start + gs] {
            let a = v.abs();
            if a > wmax {
                wmax = a;
            }
        }
        let scale = if wmax > 0.0 { wmax / Q_MAX } else { 0.0 };
        out_s[g] = scale;
        if scale > 0.0 {
            for i in 0..gs {
                out_q[start + i] = (x[start + i] / scale).round().clamp(-127.0, 127.0) as i8;
            }
        } else {
            out_q[start..start + gs].fill(0);
        }
    }
}

fn matmul_q8(
    out: &mut [f32],
    xq: &[i8],
    xs: &[f32],
    w: &QTensor,
    n: usize,
    d: usize,
    gs: usize,
) {
    for i in 0..d {
        let mut val = 0.0f32;
        let row_base = i * n;
        let mut j = 0usize;
        while j < n {
            let mut ival: i32 = 0;
            for k in 0..gs {
                ival += (w.q[row_base + j + k] as i32) * (xq[j + k] as i32);
            }
            val += (ival as f32) * w.s[(row_base + j) / gs] * xs[j / gs];
            j += gs;
        }
        out[i] = val;
    }
}

fn apply_rope(
    q: &mut [f32],
    k: &mut [f32],
    pos: usize,
    dim: usize,
    kv_dim: usize,
    head_size: usize,
) {
    let mut i = 0usize;
    while i < dim {
        let head_dim = i % head_size;
        let freq = 1.0f32 / ROPE_THETA.powf((head_dim as f32) / (head_size as f32));
        let val = (pos as f32) * freq;
        let (fci, fcr) = val.sin_cos();
        let rotn = if i < kv_dim { 2 } else { 1 };
        for v in 0..rotn {
            let vec = if v == 0 { &mut *q } else { &mut *k };
            let v0 = vec[i];
            let v1 = vec[i + 1];
            vec[i] = v0 * fcr - v1 * fci;
            vec[i + 1] = v0 * fci + v1 * fcr;
        }
        i += 2;
    }
}

#[allow(clippy::too_many_arguments)]
fn attend(
    s: &mut RunState,
    layer: usize,
    pos: usize,
    n_heads: usize,
    seq_len: usize,
    kv_dim: usize,
    kv_mul: usize,
    head_size: usize,
) {
    let loff = layer * seq_len * kv_dim;
    let inv_sqrt = 1.0f32 / (head_size as f32).sqrt();
    for h in 0..n_heads {
        let q_slice = &s.q[h * head_size..(h + 1) * head_size];
        let att_slice = &mut s.att[h * seq_len..h * seq_len + pos + 1];
        let kv_head_off = (h / kv_mul) * head_size;
        for (t, att_slot) in att_slice.iter_mut().enumerate() {
            let k_start = loff + t * kv_dim + kv_head_off;
            let k_slice = &s.key_cache[k_start..k_start + head_size];
            let mut score = 0.0f32;
            for i in 0..head_size {
                score += q_slice[i] * k_slice[i];
            }
            *att_slot = score * inv_sqrt;
        }
        softmax(att_slice);
        let xb_slice = &mut s.xb[h * head_size..(h + 1) * head_size];
        xb_slice.fill(0.0);
        for (t, &a) in att_slice.iter().enumerate() {
            let v_start = loff + t * kv_dim + kv_head_off;
            let v_slice = &s.value_cache[v_start..v_start + head_size];
            for i in 0..head_size {
                xb_slice[i] += a * v_slice[i];
            }
        }
    }
}

fn swiglu(hb: &mut [f32], hb2: &[f32]) {
    for i in 0..hb.len() {
        let v = hb[i];
        let silu = v * (1.0f32 / (1.0f32 + (-v).exp()));
        hb[i] = silu * hb2[i];
    }
}

fn random_f32(state: &mut u64) -> f32 {
    *state ^= *state >> 12;
    *state ^= *state << 25;
    *state ^= *state >> 27;
    let x = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
    ((x >> 8) as f32) / ((1u64 << 24) as f32)
}

fn sample_token(logits: &[f32], temperature: f32, top_p: f32, rng: &mut u64) -> usize {
    if temperature <= 0.0 {
        let mut best = 0usize;
        let mut best_val = logits[0];
        for (i, &v) in logits.iter().enumerate().skip(1) {
            if v > best_val {
                best_val = v;
                best = i;
            }
        }
        return best;
    }
    let mut probs: Vec<f32> = logits.iter().map(|&v| v / temperature).collect();
    softmax(&mut probs);
    let coin = random_f32(rng).clamp(0.0, 0.999_999);
    if top_p <= 0.0 || top_p >= 1.0 {
        let mut cdf = 0.0f32;
        for (i, &p) in probs.iter().enumerate() {
            cdf += p;
            if coin < cdf {
                return i;
            }
        }
        return probs.len() - 1;
    }
    let cutoff = (1.0 - top_p) / ((probs.len() - 1).max(1) as f32);
    let mut kept: Vec<(usize, f32)> = probs
        .iter()
        .enumerate()
        .filter(|&(_, &p)| p >= cutoff)
        .map(|(i, &p)| (i, p))
        .collect();
    if kept.is_empty() {
        return 0;
    }
    kept.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut cum = 0.0f32;
    let mut last_idx = kept.len() - 1;
    for (idx, &(_, p)) in kept.iter().enumerate() {
        cum += p;
        if cum > top_p {
            last_idx = idx;
            break;
        }
    }
    let r = coin * cum;
    let mut cdf = 0.0f32;
    for &(tok_id, p) in &kept[..=last_idx] {
        cdf += p;
        if r < cdf {
            return tok_id;
        }
    }
    kept[last_idx].0
}

fn synthetic_tokenizer() -> Tokenizer {
    let pieces = [
        "<unk>", "<s>", "</s>", " ", "h", "i", "o", "k", "r", "e", "a", "d", "y", "!", "1", "2",
    ];
    let mut buf = Vec::new();
    buf.extend_from_slice(&4u32.to_le_bytes());
    for (i, p) in pieces.iter().enumerate() {
        buf.extend_from_slice(&(-(i as f32)).to_le_bytes());
        buf.extend_from_slice(&(p.len() as u32).to_le_bytes());
        buf.extend_from_slice(p.as_bytes());
    }
    Tokenizer::from_bytes(&buf, pieces.len()).expect("valid synthetic tokenizer")
}

/// Builds a tiny deterministic in-memory `v0` fp32 model for offline self-tests.
pub fn build_synthetic_v0_model() -> (Transformer, Tokenizer) {
    let cfg = ModelConfig {
        dim: 8,
        hidden_dim: 16,
        n_layers: 1,
        n_heads: 2,
        n_kv_heads: 1,
        vocab_size: 16,
        seq_len: 32,
        shared_weights: true,
        group_size: 0,
    };
    let det_vec = |n: usize, seed: u32| -> Vec<f32> {
        (0..n)
            .map(|i| (((i as u32).wrapping_mul(1103515245).wrapping_add(seed)) % 1000) as f32 / 2500.0 - 0.2)
            .collect()
    };
    let weights = Weights::Fp32 {
        token_embedding: det_vec(cfg.vocab_size * cfg.dim, 7),
        rms_att: vec![1.0; cfg.n_layers * cfg.dim],
        wq: det_vec(cfg.n_layers * cfg.dim * cfg.dim, 11),
        wk: det_vec(cfg.n_layers * cfg.dim * cfg.kv_dim(), 13),
        wv: det_vec(cfg.n_layers * cfg.dim * cfg.kv_dim(), 17),
        wo: det_vec(cfg.n_layers * cfg.dim * cfg.dim, 19),
        rms_ffn: vec![1.0; cfg.n_layers * cfg.dim],
        w1: det_vec(cfg.n_layers * cfg.dim * cfg.hidden_dim, 23),
        w2: det_vec(cfg.n_layers * cfg.hidden_dim * cfg.dim, 29),
        w3: det_vec(cfg.n_layers * cfg.dim * cfg.hidden_dim, 31),
        rms_final: vec![1.0; cfg.dim],
        wcls: None,
    };
    let state = RunState::new(&cfg);
    let model = Transformer {
        config: cfg,
        format: ModelFormat::Fp32V0,
        weights,
        state,
        weight_bytes: cfg.approx_params() as usize * 4,
        source_label: "synthetic-v0-selftest".to_owned(),
    };
    (model, synthetic_tokenizer())
}

/// Builds a tiny deterministic in-memory `v2` Q8_0 model for offline self-tests.
pub fn build_synthetic_q8_model() -> (Transformer, Tokenizer) {
    let gs = 4usize;
    let cfg = ModelConfig {
        dim: 8,
        hidden_dim: 16,
        n_layers: 1,
        n_heads: 2,
        n_kv_heads: 1,
        vocab_size: 16,
        seq_len: 32,
        shared_weights: true,
        group_size: gs,
    };
    let det_qt = |n: usize, seed: u32| -> QTensor {
        let f: Vec<f32> = (0..n)
            .map(|i| (((i as u32).wrapping_mul(1664525).wrapping_add(seed)) % 1000) as f32 / 2500.0 - 0.2)
            .collect();
        QTensor::quantize_from(&f, gs)
    };
    let q_tokens = det_qt(cfg.vocab_size * cfg.dim, 41);
    let token_embedding = q_tokens.dequantize(gs);
    let weights = Weights::Q8_0 {
        group_size: gs,
        q_tokens,
        token_embedding,
        rms_att: vec![1.0; cfg.n_layers * cfg.dim],
        rms_ffn: vec![1.0; cfg.n_layers * cfg.dim],
        rms_final: vec![1.0; cfg.dim],
        wq: vec![det_qt(cfg.dim * cfg.dim, 43)],
        wk: vec![det_qt(cfg.dim * cfg.kv_dim(), 47)],
        wv: vec![det_qt(cfg.dim * cfg.kv_dim(), 53)],
        wo: vec![det_qt(cfg.dim * cfg.dim, 59)],
        w1: vec![det_qt(cfg.dim * cfg.hidden_dim, 61)],
        w2: vec![det_qt(cfg.hidden_dim * cfg.dim, 67)],
        w3: vec![det_qt(cfg.dim * cfg.hidden_dim, 71)],
        wcls: None,
    };
    let state = RunState::new(&cfg);
    let model = Transformer {
        config: cfg,
        format: ModelFormat::Q8_0V2,
        weights,
        state,
        weight_bytes: cfg.approx_params() as usize,
        source_label: "synthetic-q8_0-selftest".to_owned(),
    };
    (model, synthetic_tokenizer())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q8_0_binary_header_round_trip_parses_and_generates() {
        let gs = 4usize;
        let dim = 8usize;
        let hd = 8usize;
        let kv_dim = 4usize;
        let v = 16usize;
        let mut buf = vec![0u8; CHECKPOINT_HEADER_BYTES_V2];
        buf[0..4].copy_from_slice(&CHECKPOINT_MAGIC_V2.to_le_bytes());
        buf[4..8].copy_from_slice(&2i32.to_le_bytes());
        buf[8..12].copy_from_slice(&(dim as i32).to_le_bytes());
        buf[12..16].copy_from_slice(&(hd as i32).to_le_bytes());
        buf[16..20].copy_from_slice(&1i32.to_le_bytes());
        buf[20..24].copy_from_slice(&2i32.to_le_bytes());
        buf[24..28].copy_from_slice(&1i32.to_le_bytes());
        buf[28..32].copy_from_slice(&(v as i32).to_le_bytes());
        buf[32..36].copy_from_slice(&16i32.to_le_bytes());
        buf[36] = 1;
        buf[37..41].copy_from_slice(&(gs as i32).to_le_bytes());

        // rms weights (att, ffn, final)
        for _ in 0..(dim * 3) {
            buf.extend_from_slice(&1.0f32.to_le_bytes());
        }
        let push_qt = |buf: &mut Vec<u8>, size: usize| {
            buf.extend(std::iter::repeat(12u8).take(size));
            for _ in 0..(size / gs) {
                buf.extend_from_slice(&0.01f32.to_le_bytes());
            }
        };
        push_qt(&mut buf, v * dim); // q_tokens
        push_qt(&mut buf, dim * dim); // wq
        push_qt(&mut buf, dim * kv_dim); // wk
        push_qt(&mut buf, dim * kv_dim); // wv
        push_qt(&mut buf, dim * dim); // wo
        push_qt(&mut buf, dim * hd); // w1
        push_qt(&mut buf, hd * dim); // w2
        push_qt(&mut buf, dim * hd); // w3

        let mut model = Transformer::from_bytes(&buf, "test_q8.bin".to_owned()).expect("parse v2");
        assert_eq!(model.summary().format, ModelFormat::Q8_0V2);
        let tok = synthetic_tokenizer();
        let res = model
            .generate(&tok, &GenerationRequest { prompt: "ok".to_owned(), steps: 6, temperature: 0.0, top_p: 1.0, seed: 1 })
            .expect("generate q8");
        assert_eq!(res.tokens_generated, 6);
    }

    #[test]
    fn rejects_malformed_checkpoints() {
        assert!(Transformer::from_bytes(&[0u8; 10], "bad.bin".to_owned()).is_err());
        let mut bad = vec![0u8; CHECKPOINT_HEADER_BYTES_V2];
        bad[0..4].copy_from_slice(&CHECKPOINT_MAGIC_V2.to_le_bytes());
        bad[4..8].copy_from_slice(&99i32.to_le_bytes());
        assert!(Transformer::from_bytes(&bad, "bad_ver.bin".to_owned()).is_err());
    }
}
