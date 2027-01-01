# Project Handoff — Campus Wali Coffee (`BHOJANTRA`)

**Date:** 2026-12-31
**Git Repository:** `<workspace>/native` (branch `main`, desktop shell merged from `ui/desktop-shell`)
**Upstream OpenWA Clone:** `<workspace>/OpenWA` (`v0.43.0`, MIT, **100% unmodified**)
**Canonical Branding:** `Campus wali coffee` → `Bhojanantra app by Agrigence` → Support: `info@agrigence.in` · Default currency: `₹` (INR) · Default country code: `+91`

---

## 1. Mandatory Rules (`AGENTS.md`)

1. **Core native languages inside `native/` (outside `native/adapters/`):** strictly **Rust**, **Java**, and/or **C++**. Zero JS/TS/Kotlin/Swift/Obj-C/Python/Go/C#/Dart inside first-party core app code.
   - macOS system tray (`NSStatusBar`), `WKWebView` cookie block, and kiosk lockdown use **pure-Rust Objective-C C-ABI** (`objc_msgSend`, `&_NSConcreteStackBlock`).
   - Windows kiosk lockdown and tray hooks use pure-Rust Win32 FFI.
2. **Isolated adapters (`native/adapters/`):** external open-source scripts/compose stacks (including stdlib-only Python scripts) live strictly isolated over loopback HTTP/IPC with original licenses preserved verbatim and documented in `native/THIRD_PARTY_NOTICES.md`.
3. **Three exact native targets:**
   - **Android** (`com.bhojantra.app` — flavors: `Founder`, `Staff`, `Attendance`, `Kitchen`) — desktop OpenWA sidecar strictly excluded via `#[cfg(not(target_os = "android"))]`.
   - **Windows** (`BHOJANTRA.Windows`)
   - **macOS** (`com.bhojantra.macos`)
4. **Workspace path:** quote paths if your workspace directory contains spaces.

---

## 2. Folder & Disk Layout (Post-Cleanup)

```text
<workspace>/
├── AGENTS.md                                          (4 KB)
├── All_Repos_and_Handoff_Complete_Feature_Catalog.pdf (160 KB)
├── Restaurant_POS_All_Repos_Guide_and_Merge_Plan.pdf  (108 KB)
├── native/                                            (2.0 GB — git repo)
│   ├── Cargo.toml / Cargo.lock / THIRD_PARTY_NOTICES.md / README.md
│   ├── crates/
│   │   ├── bhojantra-core/        (domain models, GST/paise math, bill_template.rs, qr.rs, face_vault.rs, kiosk_lockdown.rs, sample.rs, state.rs)
│   │   ├── bhojantra-messaging/   (openwa.rs REST client, supervisor.rs process/webhook manager, BookingFsm, setup.rs)
│   │   ├── bhojantra-micro-llm/   (pure-Rust tiny LLM + formant WAV voice)
│   │   ├── bhojantra-print/       (ESC/POS + CWC-styled PDF 1.4 invoice generator)
│   │   ├── bhojantra-server/      (local HTTP backend server, 89 unit tests)
│   │   └── bhojantra-ui/          (shared Liquid Glass 3D egui UI, local_menu_server.rs, openwa_bridge.rs, views/*)
│   ├── apps/
│   │   ├── android/               (Java NativeActivity + FaceCaptureActivity + MobileFaceNet-192 TFLite XNNPACK)
│   │   ├── macos/                 (eframe wgpu/Metal + kiosk_macos.rs + openwa_macos.rs NSStatusBar/WKWebView)
│   │   └── windows/               (eframe wgpu/DX12 + kiosk_win32.rs + openwa_windows.rs)
│   ├── adapters/                  (docker-compose.all.yml, service_hub.py, openwa/, hrms/, erpnext/, ury/, orderrestro/, micro-llm/, seb-lockdown/, smart-attendance/)
│   ├── scripts/                   (package_windows_openwa.ps1)
│   ├── build/openwa-bundle/macos-arm64/   (658 MB — Node v22.24.0 + Python 3.12.16 + built OpenWA + dashboard + MIT LICENSE)
│   └── dist/                              (1.3 GB — built macOS app, DMG, Android APKs, server/print binaries)
└── 14 read-only cloned reference repos:
    OpenWA (68M), erpnext (236M), hrms (48M), ury (11M), orderrestro (160M),
    micro-llm (106M), liquid-glass-react (194M), seb-win-refactoring (16M),
    FaceRecognition-Android (65M), Smart-Attendance (260K),
    Smart-Attendance-System-using-Face-Recognition (345M),
    Restuarant-POS-System (11M), Kapmeta_store (4.8M), PetPoojaBackend (344K)
```

Cleanup previously reclaimed ~24.6 GB by removing regenerable `native/target/` (`23G`), `native/build/openwa-stage/` (`801M`), `native/apps/android/{build,.gradle,app/build,jniLibs}` (`~782M`), and a stale universal APK (`22M`). **Next `cargo build` will regenerate `native/target/`.**

---

## 3. Runtime Architecture & Loopback Ports

All local services bind strictly to `127.0.0.1` (zero Docker, Redis, Postgres, MinIO, or Chromium required for core app + OpenWA):

| Port | Service | Owner | Notes |
| :--- | :--- | :--- | :--- |
| **`2785`** | OpenWA `v0.43.0` (`Baileys` + SQLite + Dashboard) | `supervisor.rs` (bundled Node `v22.24.0`) | Falls back to free port via UI if occupied; `runtime.json` stores `active_port` |
| **`2790`** | HMAC-SHA256 Webhook Listener | `supervisor.rs` (pure Rust) | Verifies `X-OpenWA-Signature: sha256=<hex>`, deduplicates by `idempotencyKey`, routes `message.received` to `BookingFsm` |
| **`8788`** | Localhost QR Ordering Server | `local_menu_server.rs` (pure Rust) | `GET /order?o=BJ-01`, `GET /api/menu`, `POST /api/order`; enforces `+91` mobile, honors optional GST, auto-shares bill on WhatsApp |
| **`8001–8004`** | Optional Service Hub Docker stacks | `adapters/service_hub.py` | `hrms:8001`, `erpnext:8002`, `ury:8003`, `orderrestro:8004` (only if started manually) |

### First-Run Data & Secrets (`~/Library/Application Support/CampusWaliCoffee/openwa/`)
- `secrets.env` (`0600` perms, generated once from OS CSPRNG, **never rotated**): `API_MASTER_KEY`, `API_KEY_PEPPER`, `OPENWA_WEBHOOK_SECRET`, `OPENWA_PORT`, `OPENWA_SESSION_ID` (`cwc-main`).
- `runtime.json` (`0600`): live `active_port`, `webhook_port`, `pid`, `started_at_unix`.
- `data/`: `main.sqlite`, `openwa.sqlite`, `sessions/`, `baileys/`, `media/`, `plugins/`, `.api-key`, `.env.generated`.
- `logs/openwa.log`: stdout/stderr capture + 60-line in-memory tail ring buffer.
- **Paired WhatsApp Session (template):** `cwc-main` (`<session-uuid>`), phone `<paired-wa-phone>`, status `ready`. Auto-registered webhook → `http://127.0.0.1:2790/webhook` (`["message.received", "poll.vote"]`).

---

## 4. Key Completed Work (`native/` git log)

- **`ecc62e6`** — Fixed WhatsApp bot: set `WEBHOOK_SSRF_PROTECT=false` & `WEBHOOK_SSRF_REDIRECTS=false` (env-only), pinned webhook listener to `:2790`, auto-registered webhook on OpenWA `READY`, defaulted `BOT_ENABLED=true`, rebranded `BookingFsm` to Campus Wali Coffee (`₹`), and loaded real **CWC Gorakhpur** outlets & Pure Veg menu.
- **`791c3cf` / `1017ac3`** — Added pure-Rust localhost QR ordering server (`local_menu_server.rs`, auto-started on `:8788`), `wa.me/` ordering link, and `BookingFsm` webhook hook.
- **`fe53714`** — Added QR Ordering Link copy, live EC Level H QR preview, and PNG/SVG download to Menu Catalog (`views/catalog.rs`).
- **`4cdc08e`** — Added optional GST toggle & selectable `%` rate rules (`0% Exempt`, `5%`, `12%`, `18%`, `28%`, Custom `%`, CGST+SGST split vs flat, inclusive/exclusive, optional GSTIN) in Onboarding Step 1, Step 3 Review, Settings → Tax & Currency, POS, WhatsApp bills, HTML bills, and PDFs (`BILL OF SUPPLY` when GST is off).
- **`d89bcdc`** — Enforced mandatory `+91`-default customer mobile number on every bill (`bill_template.rs`, `pos.rs`, `state.rs`), matched CWC email bill template, styled `bhojantra-print/src/pdf.rs` to match, and auto-dispatched CWC bill text + PDF on WhatsApp (`Idempotency-Key` safe).
- **`5c07f6b`** — Added in-panel scannable WhatsApp QR code renderer (`openwa_panel.rs`) and race-free `WKHTTPCookieStore` C-ABI Objective-C completion block (`&_NSConcreteStackBlock` + `NSHTTPCookie.cookiesWithResponseHeaderFields:forURL:`) for zero-edit OpenWA auto-sign-in.
- **`373b842`** — Bundled unmodified OpenWA `v0.43.0` + Node `v22.24.0` + Python `3.12.16` + MIT license, added `supervisor.rs`, extended Rust `openwa.rs` client (UUID resolution, media, webhooks, rate limiter, non-duplicate retries), added stdlib Python `adapters/openwa/openwa_client.py` + mock tests, macOS `NSStatusBar` tray (`CWC WA`) with hide-on-close & `Quit (Stops OpenWA)`, `SIGTERM`/`SIGINT` + `atexit` cleanup, Windows bridge stub & `scripts/package_windows_openwa.ps1`, and `adapters/openwa/MANUAL_TEST_SPARE_NUMBER.md`.
- **`14617b9` / `a021209` / `eaa6acf` / `e33b2a2`** — Android on-device front-camera face enrollment/1:N auth with `MobileFaceNet-192` TFLite XNNPACK, eye alignment, zero-click iOS Face ID–style 5-angle radial auto-enroll, and CSV attendance register.
- **`b810f86`** — Unified Service Hub orchestrator (`service_hub.py`, `docker-compose.all.yml`, `/v1/services/*`, Settings UI).
- **`5f403b0`** — SEB-exact 14-policy Kiosk Lockdown (`kiosk_lockdown.rs`, `kiosk_macos.rs`, `kiosk_win32.rs`, Android `startLockTask`, isolated MPL-2.0 `adapters/seb-lockdown/`).

---

## 5. Built Artifacts & Verification Status

| Artifact | Path | Size / Stamp | Status |
| :--- | :--- | :--- | :--- |
| macOS Desktop copy | `~/Desktop/Campus wali coffee.app` | `690M` (updated `ecc62e6`) | Latest binary + bundled OpenWA/Node/Python |
| macOS Dist App | `native/dist/BHOJANTRA.app` | `690M` (updated `ecc62e6`) | Latest binary + bundled OpenWA/Node/Python |
| macOS DMG | `native/dist/BHOJANTRA-1.0.0-arm64.dmg` | `419M` (Dec 31 18:22) | Latest (`ecc62e6`) |
| Android APKs (4) | `native/dist/BHOJANTRA-{Founder,Staff,Attendance,Kitchen}-debug.apk` | `51M` each (Dec 31 17:08) | **Stale vs latest commits** (from `14617b9`; `cargo check` passes on `ecc62e6`) |
| Server & Print binaries | `native/dist/bin/{bhojantra-server,bhojantra-print-agent}` | `15M` / `828K` (Dec 30–31) | Pre-`d89bcdc` snapshot |

### Latest Verified Test Results
- `bhojantra-core`: **56/56 passed**
- `bhojantra-messaging`: **9/9 passed**
- `bhojantra-print`: **6/6 passed**
- `bhojantra-server`: **89/89 passed** (pre-`4cdc08e`; `features_71_to_75` re-verified after `d89bcdc`)
- Bundled Python 3.12 `adapters/openwa/test_openwa_client.py`: **3/3 passed**
- Cross-target compile (`0` warnings): `bhojantra-macos` (release), `bhojantra-windows` (`cargo check`), `bhojantra-android` (`aarch64-linux-android` `cargo check`).
- Live tests verified: clean-setup boot (`env -i HOME=<tmp> PATH=/usr/bin:/bin`, ready ~11s cold / ~3s warm, `0600` secrets, cookie auto-sign-in, `SIGTERM` cleanup, port-in-use guard), live Baileys QR PNG, live WhatsApp order delivery + PDF bill sent to test number, live `:8788/api/menu` serving CWC Gorakhpur data, `POST /api/order` rejecting empty mobile (`HTTP 400`), and OpenWA `/webhooks/{id}/test` returning `200 {"success":true,"statusCode":200}`.

---

## 6. Loaded Real Campus Wali Coffee Data (Gorakhpur)

Sourced from public CWC Gorakhpur catalog data:
- **Outlets:** `DDU University` (`BJ-01`, `26.7486, 83.3806`), `BRD Medical College` (`BJ-02`, `26.8113, 83.3977`), `Betihata` (`BJ-03`, `26.7432, 83.3679`). FSSAI: `22726271000024`. Outlet phones: `+917084311204`, `+918726292621`.
- **Pure Veg Menu (editable placeholder INR prices, since `site-data.json` had `null` counter prices):**
  1. `Hot Beaten Coffee` (`₹40`)
  2. `Campus Wali Special Coffee` (`₹60`)
  3. `Cold Coffee` (`₹80`)
  4. `French Fries` (`₹70`)
  5. `Sandwich` (`₹60`)
  6. `Cookies & Biscuits` (`₹30`)
  7. Plus 4 extras: `Masala Chai` (`₹40`), `Cold Coffee + Ice Cream` (`₹110`), `Peri Peri Fries` (`₹90`), `Cheese Grilled Sandwich` (`₹90`).

---

## 7. Quick Commands

```bash
# Run Rust tests
cd "<workspace>/native"
cargo test -p bhojantra-core -p bhojantra-messaging -p bhojantra-print -p bhojantra-server

# Run Python client mock tests with bundled Python 3.12
cd "<workspace>/native/adapters/openwa"
"../../build/openwa-bundle/macos-arm64/python/bin/python3" -m unittest -v test_openwa_client.py

# Rebuild macOS release binary (regenerates native/target/)
cd "<workspace>/native"
cargo build --release -p bhojantra-macos

# Re-check Windows & Android
cargo check -p bhojantra-windows
cargo check --target aarch64-linux-android -p bhojantra-android

# Check OpenWA upstream remains untouched
git -C "<workspace>/OpenWA" status -sb

# Windows x64 OpenWA bundle staging (must run on Windows x64)
powershell -ExecutionPolicy Bypass -File "<workspace>/native/scripts/package_windows_openwa.ps1"
```

### Updating OpenWA Later
1. Replace/update read-only `<workspace>/OpenWA` with a newer release tag (keep it unmodified).
2. Copy into a temp staging dir, build with Node 22 LTS and `PUPPETEER_SKIP_DOWNLOAD=true` (`npm ci && npm run build && npm --prefix dashboard ci && npm --prefix dashboard run build && npm prune --omit=dev`).
3. Refresh `native/build/openwa-bundle/<platform>/openwa/` (preserving `OPENWA_LICENSE_MIT.txt`) and rebuild `.app`/`.dmg` (or Windows installer). User SQLite DBs, Baileys auth, and `secrets.env` in `<AppData>/openwa/` persist automatically across upgrades.

---

## 8. Known Gaps, Untested Areas & Recommended Next Steps

1. **Android APK rebuild needed:** Re-run Gradle packaging for all 4 flavors (`Founder`, `Staff`, `Attendance`, `Kitchen`) so the APKs in `native/dist/` pick up commits `d89bcdc` (`+91` mandatory mobile + CWC template), `4cdc08e` (optional GST + `%` rules), `fe53714` (Menu QR copy/download), and `ecc62e6` (real CWC Gorakhpur data).
2. **Windows x64 runtime & installer untested:** Must be staged and tested on a Windows x64 machine (native Node addons `better-sqlite3`/`sharp`, `node.exe`, `python.exe`, Inno/WiX installer, and WebView2 auto-sign-in wrapper replacing the current Edge `--app=` launcher in `openwa_windows.rs`).
3. **Interactive live checks recommended:**
   - Send `MENU` from a second WhatsApp number to your paired WhatsApp number (`https://wa.me/<paired-phone>?text=MENU`) to confirm the live end-to-end bot reply loop (`MENU → item # → qty → DINEIN/TAKEAWAY/DELIVERY → CONFIRM`).
   - Visually confirm the `Campus wali coffee — OpenWA Dashboard` `WKWebView` window opens directly signed in (cookie block verified crash-free; inside pixels were not programmatically captured).
4. **Minor polish items:**
   - Replace placeholder INR prices in `sample.rs` with finalized Campus Wali Coffee counter prices.
   - `local_menu_server.rs` returns `404` for `HEAD /order` (`GET` and `POST` work fine).
   - `bhojantra-server` `POST /v1/orders` currently keeps `customer_phone` optional (so existing API tests pass), while the native POS GUI enforces required `+91` strictly.
   - Note: `BookingFsm` (`MENU → CONFIRM`) replies with order confirmation text; optionally wire `CONFIRM` to insert a real `OrderRecord` into `AppState.orders` / KDS and emit a CWC bill PDF automatically.
   - Baileys caveat: unofficial WhatsApp Web client carries higher account-ban risk than the official WhatsApp Business Cloud API; keep pacing enabled and use a dedicated number for production.
   - Minor UI spacing: `Comms & Sync` header sits close to the `FOUNDER` pill at `1360px` width.
   - Note on macOS signing: `.app` and `.dmg` are ad-hoc signed (`codesign --sign -`), not Apple Developer ID notarized.
