//! Offline Tiny-LLM (`llama2.c` v0 fp32 & v2 Q8_0) + clean-room retro formant
//! voice-callout routes (`/v1/micro-llm/*`).
//!
//! - Uses `bhojantra-micro-llm` directly in pure Rust (zero Python, zero network).
//! - Rejects path traversal / symlinks escaping `BHOJANTRA_MODELS_DIR`.
//! - Desktop serial port scan is strictly excluded on Android.
//! - Persists configuration metadata only (never raw weight blobs) to
//!   `BHOJANTRA_DATA_DIR/bhojantra_micro_llm_ext.json`.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::Role;
use bhojantra_micro_llm::{
    list_models_in_dir, resolve_safe_model_path, run_synthetic_self_test, scan_serial_ports,
    synthesize_wav, GenerationRequest, Tokenizer, Transformer, VoicePreset, CLAUSE_MAX_CHARS,
    DEFAULT_MAX_MODEL_BYTES, DEFAULT_MAX_STEPS, MCU_BUDGET_SPECS, RESPELLINGS,
    STORIES260K_GOLDEN_OUTPUT, STORIES260K_GOLDEN_PROMPT, STORIES260K_GOLDEN_STEPS,
    VOICE_PRESETS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MicroLlmState {
    #[serde(default = "default_preset_id")]
    pub default_voice_preset: String,
    #[serde(default)]
    pub models_dir: String,
    #[serde(default)]
    pub loaded_model_file: Option<String>,
    #[serde(default)]
    pub loaded_tokenizer_file: Option<String>,
    #[serde(default)]
    pub esp32_serial_port: Option<String>,
    #[serde(default)]
    pub last_tok_per_sec: f64,
    #[serde(default)]
    pub last_self_test_ok: Option<bool>,
    #[serde(default)]
    pub generations_count: u64,
    #[serde(skip)]
    pub runtime_model: Option<Transformer>,
    #[serde(skip)]
    pub runtime_tokenizer: Option<Tokenizer>,
}

fn default_preset_id() -> String {
    VoicePreset::ClearCounter.id().to_owned()
}

impl Default for MicroLlmState {
    fn default() -> Self {
        let env_dir = std::env::var("BHOJANTRA_MODELS_DIR").unwrap_or_default();
        Self {
            default_voice_preset: default_preset_id(),
            models_dir: env_dir,
            loaded_model_file: None,
            loaded_tokenizer_file: None,
            esp32_serial_port: None,
            last_tok_per_sec: 0.0,
            last_self_test_ok: None,
            generations_count: 0,
            runtime_model: None,
            runtime_tokenizer: None,
        }
    }
}

impl MicroLlmState {
    pub fn load_from(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    fn effective_models_dir(&self) -> Option<PathBuf> {
        if !self.models_dir.trim().is_empty() {
            return Some(PathBuf::from(self.models_dir.trim()));
        }
        std::env::var("BHOJANTRA_MODELS_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    }
}

fn can_manage_models(role: Role) -> bool {
    matches!(role, Role::Founder | Role::Owner | Role::Admin | Role::Manager)
}

impl ServerState {
    pub fn dispatch_micro_llm_ext(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let path = req.path.as_str();
        if !path.starts_with("/v1/micro-llm/") {
            return None;
        }
        let method = req.method.as_str();
        Some(match (method, path) {
            ("GET", "/v1/micro-llm/status") => self.ml_status(req, now),
            ("GET", "/v1/micro-llm/presets") => self.ml_presets(req, now),
            ("POST", "/v1/micro-llm/config") => self.ml_config(req, now),
            ("POST", "/v1/micro-llm/load") => self.ml_load(req, now),
            ("POST", "/v1/micro-llm/unload") => self.ml_unload(req, now),
            ("POST", "/v1/micro-llm/generate") => self.ml_generate(req, now),
            ("POST", "/v1/micro-llm/golden-verify") => self.ml_golden_verify(req, now),
            ("POST", "/v1/micro-llm/self-test") => self.ml_self_test(req, now),
            ("POST", "/v1/micro-llm/tts-wav") => self.ml_tts_wav(req, now),
            _ => HttpResponse::json("404 Not Found", json!({ "error": "MICRO_LLM_ROUTE_NOT_FOUND" })),
        })
    }

    fn ml_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(resp) = self.require_auth(req, now) {
            return resp;
        }
        let dir = self.micro_llm.effective_models_dir();
        let discovered = dir
            .as_deref()
            .map(list_models_in_dir)
            .unwrap_or_default();
        let summary = self.micro_llm.runtime_model.as_ref().map(|m| m.summary());
        let serial_ports = scan_serial_ports();
        HttpResponse::json(
            "200 OK",
            json!({
                "model_loaded": summary.is_some(),
                "summary": summary,
                "loaded_model_file": self.micro_llm.loaded_model_file,
                "loaded_tokenizer_file": self.micro_llm.loaded_tokenizer_file,
                "models_dir_configured": dir.is_some(),
                "available_files": discovered,
                "default_voice_preset": self.micro_llm.default_voice_preset,
                "last_tok_per_sec": self.micro_llm.last_tok_per_sec,
                "last_self_test_ok": self.micro_llm.last_self_test_ok,
                "generations_count": self.micro_llm.generations_count,
                "clause_max_chars": CLAUSE_MAX_CHARS,
                "max_steps": DEFAULT_MAX_STEPS,
                "esp32_serial_port": self.micro_llm.esp32_serial_port,
                "desktop_serial_supported": cfg!(not(target_os = "android")),
                "serial_ports": serial_ports,
                "mcu_specs": MCU_BUDGET_SPECS,
            }),
        )
    }

    fn ml_presets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(resp) = self.require_auth(req, now) {
            return resp;
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "presets": VOICE_PRESETS,
                "respellings": RESPELLINGS,
                "clause_max_chars": CLAUSE_MAX_CHARS,
                "default_preset": self.micro_llm.default_voice_preset,
            }),
        )
    }

    fn ml_config(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !can_manage_models(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "INSUFFICIENT_ROLE" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Some(preset) = v.get("default_voice_preset").and_then(Value::as_str) {
            let vp = VoicePreset::from_id(preset);
            self.micro_llm.default_voice_preset = vp.id().to_owned();
        }
        if let Some(port) = v.get("esp32_serial_port").and_then(Value::as_str) {
            #[cfg(target_os = "android")]
            {
                let _ = port;
                return HttpResponse::json(
                    "400 Bad Request",
                    json!({ "error": "SERIAL_UNAVAILABLE_ON_ANDROID" }),
                );
            }
            #[cfg(not(target_os = "android"))]
            {
                let clean = port.trim();
                self.micro_llm.esp32_serial_port = if clean.is_empty() {
                    None
                } else {
                    Some(clean.chars().take(128).collect())
                };
            }
        }
        self.log_audit(
            &sess.user_id,
            "micro_llm.config_update",
            "micro_llm",
            sess.assigned_outlets.first().map(String::as_str).unwrap_or("global"),
            now,
            &self.micro_llm.default_voice_preset.clone(),
        );
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "default_voice_preset": self.micro_llm.default_voice_preset,
                "esp32_serial_port": self.micro_llm.esp32_serial_port,
            }),
        )
    }

    fn ml_load(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !can_manage_models(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "INSUFFICIENT_ROLE" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(root_dir) = self.micro_llm.effective_models_dir() else {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "MODELS_DIR_NOT_CONFIGURED",
                    "hint": "Set BHOJANTRA_MODELS_DIR to the folder containing .bin checkpoints and tokenizer files."
                }),
            );
        };
        let model_name = v.get("model_file").and_then(Value::as_str).unwrap_or("");
        let tok_name = v.get("tokenizer_file").and_then(Value::as_str).unwrap_or("");
        let model_path = match resolve_safe_model_path(&root_dir, model_name) {
            Ok(p) => p,
            Err(msg) => {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_MODEL_PATH", "message": msg }));
            }
        };
        let tok_path = match resolve_safe_model_path(&root_dir, tok_name) {
            Ok(p) => p,
            Err(msg) => {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_TOKENIZER_PATH", "message": msg }));
            }
        };
        let model = match Transformer::load_from_file(&model_path, DEFAULT_MAX_MODEL_BYTES) {
            Ok(m) => m,
            Err(msg) => {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "MODEL_PARSE_FAILED", "message": msg }));
            }
        };
        let summary = model.summary();
        let tokenizer = match Tokenizer::load_from_file(&tok_path, summary.config.vocab_size) {
            Ok(t) => t,
            Err(msg) => {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TOKENIZER_PARSE_FAILED", "message": msg }));
            }
        };
        self.micro_llm.loaded_model_file = Some(model_name.trim().to_owned());
        self.micro_llm.loaded_tokenizer_file = Some(tok_name.trim().to_owned());
        self.micro_llm.runtime_model = Some(model);
        self.micro_llm.runtime_tokenizer = Some(tokenizer);
        self.log_audit(
            &sess.user_id,
            "micro_llm.load_model",
            model_name.trim(),
            sess.assigned_outlets.first().map(String::as_str).unwrap_or("global"),
            now,
            &summary.format_label,
        );
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "summary": summary,
                "tokenizer_file": tok_name.trim(),
            }),
        )
    }

    fn ml_unload(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !can_manage_models(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "INSUFFICIENT_ROLE" }));
        }
        self.micro_llm.runtime_model = None;
        self.micro_llm.runtime_tokenizer = None;
        self.micro_llm.loaded_model_file = None;
        self.micro_llm.loaded_tokenizer_file = None;
        HttpResponse::json("200 OK", json!({ "ok": true, "model_loaded": false }))
    }

    fn ml_generate(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let prompt = v
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if prompt.is_empty() || prompt.len() > 512 {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "PROMPT_LENGTH_INVALID" }),
            );
        }
        let steps = v
            .get("steps")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(48)
            .min(DEFAULT_MAX_STEPS);
        let temperature = v
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|f| f as f32)
            .unwrap_or(0.0)
            .clamp(0.0, 2.0);
        let top_p = v
            .get("top_p")
            .and_then(Value::as_f64)
            .map(|f| f as f32)
            .unwrap_or(0.9)
            .clamp(0.0, 1.0);
        let seed = v.get("seed").and_then(Value::as_u64).unwrap_or(now.max(1));

        let (Some(model), Some(tokenizer)) = (
            self.micro_llm.runtime_model.as_mut(),
            self.micro_llm.runtime_tokenizer.as_ref(),
        ) else {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "MODEL_NOT_LOADED",
                    "hint": "Load a llama2.c v0 FP32 or v2 Q8_0 .bin checkpoint first via POST /v1/micro-llm/load."
                }),
            );
        };

        let gen_req = GenerationRequest {
            prompt,
            steps,
            temperature,
            top_p,
            seed,
        };
        match model.generate(tokenizer, &gen_req) {
            Ok(res) => {
                self.micro_llm.last_tok_per_sec = res.tok_per_sec;
                self.micro_llm.generations_count += 1;
                let _ = sess;
                HttpResponse::json("200 OK", json!({ "ok": true, "result": res }))
            }
            Err(msg) => HttpResponse::json(
                "500 Internal Server Error",
                json!({ "error": "INFERENCE_FAILED", "message": msg }),
            ),
        }
    }

    fn ml_golden_verify(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(resp) = self.require_auth(req, now) {
            return resp;
        }
        let (Some(model), Some(tokenizer)) = (
            self.micro_llm.runtime_model.as_mut(),
            self.micro_llm.runtime_tokenizer.as_ref(),
        ) else {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "MODEL_NOT_LOADED" }),
            );
        };
        match model.generate(
            tokenizer,
            &GenerationRequest {
                prompt: STORIES260K_GOLDEN_PROMPT.to_owned(),
                steps: STORIES260K_GOLDEN_STEPS,
                temperature: 0.0,
                top_p: 0.9,
                seed: 1,
            },
        ) {
            Ok(res) => {
                let golden_match = res.text == STORIES260K_GOLDEN_OUTPUT;
                HttpResponse::json(
                    "200 OK",
                    json!({
                        "ok": golden_match,
                        "golden_match": golden_match,
                        "expected": STORIES260K_GOLDEN_OUTPUT,
                        "actual": res.text,
                        "tok_per_sec": res.tok_per_sec,
                    }),
                )
            }
            Err(msg) => HttpResponse::json(
                "500 Internal Server Error",
                json!({ "error": "VERIFY_FAILED", "message": msg }),
            ),
        }
    }

    fn ml_self_test(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(resp) = self.require_auth(req, now) {
            return resp;
        }
        let report = run_synthetic_self_test();
        self.micro_llm.last_self_test_ok = Some(report.ok);
        HttpResponse::json("200 OK", json!({ "report": report }))
    }

    fn ml_tts_wav(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(resp) = self.require_auth(req, now) {
            return resp;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let text = v
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if text.is_empty() || text.len() > 280 {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "TEXT_LENGTH_INVALID" }),
            );
        }
        let preset_id = v
            .get("preset")
            .and_then(Value::as_str)
            .unwrap_or(&self.micro_llm.default_voice_preset);
        let profile = VoicePreset::from_id(preset_id).profile();
        let audio = synthesize_wav(text, &profile);

        if query_param(req, "format") == Some("json") {
            return HttpResponse::json(
                "200 OK",
                json!({
                    "ok": true,
                    "wav_bytes": audio.wav_bytes.len(),
                    "audio": audio,
                }),
            );
        }

        let mut resp = HttpResponse::json("200 OK", Value::Null);
        resp.body.clear();
        resp.raw_body = Some(audio.wav_bytes);
        resp.extra_headers
            .push(("Content-Type".to_owned(), "audio/wav".to_owned()));
        resp.extra_headers.push((
            "Content-Disposition".to_owned(),
            "inline; filename=\"callout.wav\"".to_owned(),
        ));
        resp
    }
}
