# OpenWA Loopback Adapter (MIT License)

- **Upstream:** OpenWA (`v0.43.0`, MIT License) — Copyright (c) 2026 Yudhi Armyndharis and OpenWA Contributors. Verbatim license preserved in `LICENSE`.
- **Boundary:** Isolated external Node.js/NestJS container bound strictly to `127.0.0.1:2785`. `bhojantra-server` communicates solely over REST (`X-API-Key` + `Idempotency-Key`) and signed raw-body webhooks (`X-OpenWA-Signature: sha256=<hex>`).
- **Platform gate:** Desktop-only (`Windows` & `macOS`). Excluded from `com.bhojantra.app` (Android).
- **Usage:** Copy `.env.example` to `.env`, run `docker compose up -d`, mint an `OPERATOR` key scoped to `pos-whatsapp`, register webhook `http://host.docker.internal:<server_port>/v1/messaging/webhook`, then `PATCH /v1/messaging/config` with `{"provider_mode":"openwa","sidecar_url":"http://127.0.0.1:2785","openwa_session_id":"pos-whatsapp"}`.
