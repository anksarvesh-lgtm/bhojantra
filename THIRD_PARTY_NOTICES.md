# Third-Party Notices

`BHOJANTRA` uses open-source libraries and optional isolated external services that remain subject to their respective upstream licenses and copyright notices:

- **Rust crates** (resolved via `Cargo.lock`, primarily MIT / Apache-2.0):
  - `chrono`
  - `eframe`
  - `egui`
  - `image`
  - `serde`
  - `serde_json`
  - `winit` (Android target)
- **Android Platform / SDK** — Apache-2.0 (build-time toolchain).
- **Hind Typeface (`Hind-Regular.ttf`, `Hind-Bold.ttf`)** — SIL Open Font License 1.1 (`crates/bhojantra-ui/assets/fonts/OFL.txt`), copied from `CWC GKP` brand assets for crisp Latin/Devanagari/`₹` readability across Android, Windows, and macOS.
- **Liquid Glass Optical Model (`liquid-glass-react` concept)** — MIT License, Copyright 2025 Max Rovensky. Translated natively to pure Rust in `crates/bhojantra-ui/src/liquid_glass.rs` (zero JS/TS/React code).
- **Desktop Shell Reference — `StarKnightt/macos-web`** (commit `9204854a32ccf37afc23d3750c4f33d101280ec7`, kept read-only outside `native/`)
  - License: **MIT License**, Copyright (c) 2026 Prasenjit Nayak.
  - Used strictly for behavioural and visual reference (cosine-bell dock wave magnification formula and glass opacity tokens, re-implemented in pure Rust in `crates/bhojantra-ui/src/shell/`). Zero HTML/CSS/JS copied into `BHOJANTRA`.
- **Desktop Shell Optical Lens Shader — `naughtyduk/liquidGL`** (commit `88f681ab7035fd55b04f63edff1841e32c4199e9`, kept read-only outside `native/`)
  - License: **MIT License**, Copyright (c) NaughtyDuk — applies **only** to `scripts/` and `package/` (does NOT apply to `assets/`; zero files from `assets/` were copied or reused).
  - The `WEBGPU_LENS_WGSL` block from `scripts/liquidGL.js` is ported to `crates/bhojantra-ui/src/shell/liquid_lens.wgsl` and its optical SDF bevel refraction / frost / chromatic dispersion parameters inform `crates/bhojantra-ui/src/shell/glass.rs`.

## Isolated External Adapter / Service Boundaries (`native/adapters/`)

All external open-source integrations are isolated from first-party Java/Rust/C++ core binaries, connected strictly over loopback HTTP/REST (`127.0.0.1`) or external model-file paths, with upstream licenses/notices preserved verbatim inside each adapter directory:

- **OpenWA (`native/adapters/openwa/`, Desktop Windows & macOS only — excluded on Android)**
  - License: **MIT License**, Copyright (c) 2026 Yudhi Armyndharis and OpenWA Contributors.
  - Verbatim license copy: `native/adapters/openwa/LICENSE` and bundled in installers as `openwa-bundle/OPENWA_LICENSE_MIT.txt` and `openwa-bundle/openwa/LICENSE`.
  - Integration: unmodified OpenWA `v0.43.0` (`ENGINE_TYPE=baileys`, SQLite, local storage, loopback `127.0.0.1` only), managed by pure-Rust supervisor (`crates/bhojantra-messaging/src/supervisor.rs`), pure-Rust client (`crates/bhojantra-messaging/src/openwa.rs`), and stdlib-only Python client (`native/adapters/openwa/openwa_client.py`).
  - Bundled runtimes:
    - **Node.js `v22.24.0`** — MIT License (official nodejs.org binary, SHA-256 verified).
    - **Python `3.12.16` (`python-build-standalone`)** — PSF License 2.0 (stdlib only, zero third-party pip packages bundled).
- **HRMS / Frappe HR (`native/adapters/hrms/`)**
  - License: **GNU General Public License v3.0 (GPL v3)**.
  - Verbatim license copy: `native/adapters/hrms/LICENSE`.
  - Copyleft obligation: GPL v3 carries source-disclosure obligations when distributing the `hrms` service or derivative works. Kept strictly isolated over loopback REST (`127.0.0.1:8001`).
- **ERPNext Accounting (`native/adapters/erpnext/`)**
  - License: **GNU General Public License v3.0 (GPL v3)**.
  - Verbatim license copy: `native/adapters/erpnext/LICENSE`.
  - Copyleft obligation: GPL v3 carries source-disclosure obligations when distributing the `erpnext` service or derivative works. Kept strictly isolated over loopback REST (`127.0.0.1:8002`).
- **URY Restaurant POS (`native/adapters/ury/`)**
  - License: **GNU Affero General Public License v3.0 (AGPL v3)**.
  - Verbatim license copy: `native/adapters/ury/LICENSE`.
  - Copyleft obligation: AGPL v3 carries source-disclosure obligations when distributed or offered over a network. Kept strictly isolated over loopback REST (`127.0.0.1:8003`), referencing read-only `../../../ury`.
- **Nodedr OrderRestro (`native/adapters/orderrestro/`)**
  - License: **GNU Affero General Public License v3.0 only (AGPL v3)**, Copyright (C) 2026 Raktim Ranjit.
  - Verbatim license & notice copies: `native/adapters/orderrestro/LICENSE`, `native/adapters/orderrestro/NOTICE`.
  - Copyleft obligation: AGPL v3 carries source-disclosure obligations when distributed or offered over a network. Kept strictly isolated over loopback REST (`127.0.0.1:8004`), referencing read-only `../../../orderrestro`.
- **Micro-LLM / `llama2.c` (`native/adapters/micro-llm/` + `native/assets/micro-llm/` + `crates/bhojantra-micro-llm/`)**
  - `karpathy/llama2.c` — **MIT License**, Copyright (c) 2023 Andrej (verbatim license copy: `native/adapters/micro-llm/LICENSE` and `native/assets/micro-llm/LICENSE_llama2c.txt`).
  - Bundled model & tokenizer data in `native/assets/micro-llm/`: `stories260K.bin`, `tok512_stories.bin`, `tokenizer.bin` (32k), `tokenizer.model` — MIT License.
  - `jake-g/esp32-llm` — **MIT License** (includes `stories260K.bin` + `tok512_stories.bin` from `karpathy/tinyllamas`, MIT License, referenced read-only outside `native/` for optional local verification).
  - Clean-room pure-Rust engine inside `crates/bhojantra-micro-llm/` (no external C/assembly copied).
- **Safe Exam Browser Windows Lockdown (`native/adapters/seb-lockdown/`)**
  - License: **Mozilla Public License 2.0 (MPL-2.0)**, Copyright (c) 2026 ETH Zürich, IT Services.
  - Verbatim license copy: `native/adapters/seb-lockdown/LICENSE.txt` (`SafeExamBrowser.Lockdown` + `SafeExamBrowser.Lockdown.Contracts`).
  - Copyleft note: MPL-2.0 is file-level copyleft; modified or distributed MPL-2.0 source files must stay under MPL-2.0 with notices preserved intact. Isolated from core Rust binaries; native Rust platform bindings (`crates/bhojantra-core/src/kiosk_lockdown.rs`, `apps/windows/src/kiosk_win32.rs`, `apps/macos/src/kiosk_macos.rs`, `apps/android/`) implement the exact 14-policy backup/auto-restore contract natively.
- **MobileFaceNet TFLite Model (`apps/android/app/src/main/assets/mobilefacenet.tflite`)**
  - License: **BSD-3-Clause License**, sourced from `MCarlomagno/FaceRecognitionAuth`.
  - Verbatim license copy: `apps/android/app/src/main/assets/LICENSE_mobilefacenet.txt`.
  - Runs 100% on-device (`112×112 RGB → 192-dim` L2-normalized embedding) via **TensorFlow Lite (`org.tensorflow:tensorflow-lite:2.16.1`, Apache-2.0)** with 4-thread XNNPACK acceleration.
- **Smart-Attendance QR Reference (`native/adapters/smart-attendance/`)**
  - License: **MIT License** (`alurubalakarthikeya/Smart-Attendance`).
  - Verbatim license copy: `native/adapters/smart-attendance/LICENSE`.
- **Unified One-App Service Hub (`native/adapters/service_hub.py`, `native/adapters/docker-compose.all.yml`)**
  - Stdlib-only Python orchestrator + Docker Compose v2 stack binding all isolated loopback adapters (`openwa:2785`, `hrms:8001`, `erpnext:8002`, `ury:8003`, `orderrestro:8004`) to `bhojantra-server` (`/v1/services/*`) using the read-only upstream clones beside `native/`.

## Reference Repositories Kept Outside `native/` (Zero Code Copied)

Per `AGENTS.md`, proprietary/all-rights-reserved or unlicensed repositories remain read-only outside `native/` and are **not** copied into `BHOJANTRA`:

- `Restuarant-POS-System` — Copyright © 2026 Navin Hariharan, **All rights reserved**.
- `FaceRecognition-Android` — no OSS license file found.
- `Smart-Attendance-System-using-Face-Recognition` — no OSS license file found (reference architecture only: eye-roll alignment, multi-frame consensus, once-per-session CSV register).
- `Smart-Attendance` — **MIT License** (`alurubalakarthikeya/Smart-Attendance`, reference kept read-only outside `native/` for QR session check-in flow).
- `Kapmeta_store` — no OSS license file found.
- `PetPoojaBackend` — no OSS license file found.
- `micro-llm` root repo — no `LICENSE` file; `tinyllm-training` submodule points to unreachable private LAN URL (`http://192.168.0.56:3000/jk/tinyllm-training.git`).
- `micro-llm/third_party/SAM` — upstream README notes copyright held by SoftVoice, Inc. with no OSS license grant; replaced by original clean-room Rust formant WAV synthesizer in `crates/bhojantra-micro-llm/src/voice.rs`.

Use `cargo metadata --format-version 1` to generate a complete machine-readable license inventory for release packaging.
