# Micro-LLM / llama2.c Reference Adapter (MIT License)

- **Upstream (`llama2.c`):** Copyright (c) 2023 Andrej — **MIT License** (verbatim license preserved in `LICENSE`).
- **Upstream (`esp32-llm`):** **MIT License** — includes `stories260K.bin` + `tok512_stories.bin` from `karpathy/tinyllamas` (MIT License) in `../../../micro-llm/esp32-llm/data/`.
- **Clean-room native core:** `crates/bhojantra-micro-llm/` implements pure-Rust `v0` FP32 & `v2` `Q8_0` inference plus an original clean-room dual-formant WAV synthesizer (`voice.rs`) — zero unlicensed `micro-llm` root or SoftVoice `SAM` code is copied into `native/`.
- **Usage:** Point `BHOJANTRA_MODELS_DIR` at `../../../micro-llm/esp32-llm/data` (or any folder holding `.bin` checkpoints and SentencePiece `tokenizer.bin` files).
