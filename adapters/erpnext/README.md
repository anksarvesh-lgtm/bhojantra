# ERPNext Accounting Loopback Adapter (GNU GPL v3)

- **Upstream:** ERPNext — **GNU General Public License v3.0**. Verbatim license preserved in `LICENSE`.
- **Copyleft Notice:** Distributing `erpnext` or derivative works requires complying with GPL v3 source-disclosure obligations. Keeping `erpnext` isolated as a separate loopback HTTP/REST service (`127.0.0.1:8002`) preserves a clean service boundary from `BHOJANTRA`'s native Rust binaries.
- **Endpoints Used:** `/api/resource/Account`, `/api/resource/Journal%20Entry`, `/api/resource/Sales%20Invoice` (`Authorization: token <key>:<secret>`).
- **Wiring:** `PATCH /v1/integrations/erpnext/config` with `{"enabled":true,"base_url":"http://127.0.0.1:8002","company":"BHOJANTRA","cost_center":"Main - BJ"}`.
