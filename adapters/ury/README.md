# URY Isolated Loopback Adapter (AGPL v3.0)

- **Upstream:** `ury` (Frappe / ERPNext Restaurant POS app) — **GNU Affero General Public License v3.0 (AGPL v3)**. Verbatim license preserved in `LICENSE`.
- **Copyleft Obligation:** AGPL v3 requires making corresponding source code available to users interacting with a modified network service. Kept strictly isolated from first-party `BHOJANTRA` Rust/Java/C++ binaries over loopback HTTP/REST (`127.0.0.1:8003`).
- **Source Location:** Points directly to the read-only upstream clone at `../../../ury` (outside `native/`).
- **Usage:** Copy `.env.example` to `.env`, supply your pinned Frappe/URY image or bench stack, and run `docker compose up -d`.
