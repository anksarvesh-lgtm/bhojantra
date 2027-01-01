# HRMS Loopback Adapter (GNU GPL v3)

- **Upstream:** Frappe HR / `hrms` — **GNU General Public License v3.0**. Verbatim license preserved in `LICENSE`.
- **Copyleft Notice:** Distributing `hrms` or derivative works requires complying with GPL v3 source-disclosure obligations. Keeping `hrms` isolated as a separate loopback HTTP/REST service (`127.0.0.1:8001`) preserves a clean service boundary from `BHOJANTRA`'s native Rust binaries.
- **Endpoints Used:** `/api/resource/Employee`, `/api/resource/Leave%20Application`, `/api/resource/Attendance`, `/api/resource/Salary%20Slip` (`Authorization: token <key>:<secret>`).
- **Wiring:** `PATCH /v1/integrations/hrms/config` with `{"enabled":true,"base_url":"http://127.0.0.1:8001","company":"BHOJANTRA"}`.
