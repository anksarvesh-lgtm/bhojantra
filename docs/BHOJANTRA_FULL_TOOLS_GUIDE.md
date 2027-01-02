# BHOJANTRA v1.1.0 — Full App, Tools & Core Working Internals Guide

> **Brand:** `BHOJANTRA` (`Campus wali coffee` · *Bhojanantra app by Agrigence*)  
> **Company:** `Agrigence` · **Support:** `info@agrigence.in`  
> **Canonical Package / Bundle ID:** `restr.agrigence.in`  
> **Version:** `1.1.0` (Android `versionCode 2`, `versionName '1.1.0'`)  
> **Repository:** `https://github.com/anksarvesh-lgtm/bhojantra` (single branch: `main`)

This document covers **both** the complete tool inventory **and** how each tool actually works under the hood (state machines, formulas, invariants, protocols, storage files, cross-tool data flows, and failure fallbacks), verified directly against the Rust source code.

---

## Table of Contents

1. [End-to-End Architecture & Cross-Tool Flow](#1-end-to-end-architecture--cross-tool-flow)
2. [Core Working Mechanics (Tool-by-Tool)](#2-core-working-mechanics-tool-by-tool)
   - [2.1 POS Register, Cart & 10-Step Pricing Pipeline](#21-pos-register-cart--10-step-pricing-pipeline)
   - [2.2 3-State Order Lifecycle, UUIDv7 & GST Rule 46 Sequencing](#22-3-state-order-lifecycle-uuidv7--gst-rule-46-sequencing)
   - [2.3 Bills, Templates, Thermal ESC/POS & PDF-1.4 Engine](#23-bills-templates-thermal-escpos--pdf-14-engine)
   - [2.4 Customer Memory Excel Workbook (`customers_memory.xlsx`)](#24-customer-memory-excel-workbook-customers_memoryxlsx)
   - [2.5 Cash Counter & Immutable Reversal Ledger](#25-cash-counter--immutable-reversal-ledger)
   - [2.6 Kitchen Display System (KDS)](#26-kitchen-display-system-kds)
   - [2.7 Menu Catalog & Localhost QR Ordering Server (`127.0.0.1:8788`)](#27-menu-catalog--localhost-qr-ordering-server-1270018788)
   - [2.8 Unified WhatsApp / OpenWA Supervisor & Client](#28-unified-whatsapp--openwa-supervisor--client)
   - [2.9 WhatsApp In-Chat Ordering Bot (`BookingFsm`)](#29-whatsapp-in-chat-ordering-bot-bookingfsm)
   - [2.10 Rotating Attendance QR, Geofencing & Anti-Spoofing](#210-rotating-attendance-qr-geofencing--anti-spoofing)
   - [2.11 4-Step Onboarding Wizard & Universal RFC 6238 2FA Core](#211-4-step-onboarding-wizard--universal-rfc-6238-2fa-core)
   - [2.12 Offline Micro-LLM & Formant Voice Callout Engine](#212-offline-micro-llm--formant-voice-callout-engine)
   - [2.13 Desktop Shell, Liquid Glass & Animated Wallpaper Engine](#213-desktop-shell-liquid-glass--animated-wallpaper-engine)
   - [2.14 Zero-Data-Loss Atomic Persistence & Recovery](#214-zero-data-loss-atomic-persistence--recovery)
   - [2.15 Kiosk Lockdown (14 Policies) & App Profile URL Gate](#215-kiosk-lockdown-14-policies--app-profile-url-gate)
   - [2.16 Service Hub & Isolated Open-Source Adapters](#216-service-hub--isolated-open-source-adapters)
3. [Complete Inventory & Reference Tables](#3-complete-inventory--reference-tables)
   - [3.1 Platform Targets & App Profiles](#31-platform-targets--app-profiles)
   - [3.2 All 12 Registered Desktop Apps](#32-all-12-registered-desktop-apps)
   - [3.3 All 27 Founder / Owner Tools & API Endpoints](#33-all-27-founder--owner-tools--api-endpoints)
   - [3.4 All 16 System Settings Panes](#34-all-16-system-settings-panes)
   - [3.5 Role-by-Role Permissions Matrix (10 Roles)](#35-role-by-role-permissions-matrix-10-roles)
   - [3.6 Service Mode Presets (6) & `OutletCapabilities` (34 Toggles)](#36-service-mode-presets-6--outletcapabilities-34-toggles)
   - [3.7 All 111 App Drawer Icons](#37-all-111-app-drawer-icons)
   - [3.8 Backend Server Modules (82 files / 76 route modules)](#38-backend-server-modules-82-files--76-route-modules)
   - [3.9 Release Artifacts (`v1.1.0`)](#39-release-artifacts-v110)

---

## 1. End-to-End Architecture & Cross-Tool Flow

BHOJANTRA runs as a pure-Rust multi-crate native application (**6 shared crates + 3 OS hosts**), with external third-party runtimes isolated strictly behind loopback (`127.0.0.1`) HTTP/IPC boundaries.

```mermaid
flowchart LR
    QR["Customer QR Browser (127.0.0.1:8788)"] -->|"POST /api/order"| Q["Incoming Orders Queue"]
    WA_IN["Customer WhatsApp Chat"] -->|"HMAC webhook"| OWA["OpenWA Sidecar (127.0.0.1:2785)"]
    OWA --> FSM["BookingFsm (geofence + menu)"]
    FSM -->|"Confirmed order"| Q
    Q --> POS["POS Register / Online Orders"]
    POS -->|"Accept order"| KDS["Live KDS (privacy-projected)"]
    POS -->|"Submit / Settle"| MATH["Pricing & Tax Engine (math.rs / ledger_math.rs)"]
    MATH --> CB["Cash Counter & Ledger"]
    MATH --> PRINT["bhojantra-print (PDF-1.4 / ESC/POS)"]
    MATH --> XLSX["customers_memory.xlsx (atomic upsert)"]
    MATH -->|"Auto-share bill + PDF"| OWA
    KDS -->|"Token ready"| VOICE["Micro-LLM Voice WAV (22,050 Hz)"]
    POS --> PERSIST["persistence.rs (app_state.json atomic)"]
    KDS --> PERSIST
    CB --> PERSIST
```

---

## 2. Core Working Mechanics (Tool-by-Tool)

### 2.1 POS Register, Cart & 10-Step Pricing Pipeline

**Source:** `bhojantra-core/src/math.rs`, `bhojantra-core/src/ledger_math.rs`, `bhojantra-ui/src/views/pos.rs`

1. **Line calculation (`recalc_line`):**
   - Sums checked modifier prices: `mod_price = Σ(max(qty, 1) × modifier.price)`.
   - Line base: `base = max(qty, 0) × unit_price + mod_price`.
   - If `item_based_tax == true`, applies item `TaxRule` (inclusive VAT extracts `base - base / (1 + rate/100)`, exclusive/percentage multiplies `base × rate/100`, fixed adds `rate`).
   - All money is rounded half-to-nearest to 2 decimals via `round2(v)` (`((v + EPSILON * sign) * 100).round() / 100`).
2. **Order-level calculation (`order_totals`):**
   - Computes `subtotal`, `cost_total` (unit + modifier costs), `discount_amount` (percentage clamped `0..=100%` or flat capped at `subtotal`), `after_discount`, `tax_amount`, `payable`, `tip_amount`, `total_with_tip`, `profit = after_discount - cost_total`, and KDS item readiness `progress_pct`.
   - Currency formatter (`format_money`) uses **Indian lakh/crore grouping** (`₹12,34,567.89`) automatically when `currency_symbol` is `₹`, `INR`, `Rs`, or `Rs.`, and standard 3-digit grouping otherwise.
3. **Authoritative Server Integer-Paise Pipeline (`compute_order_pricing_paise`):**
   - Uses exact **`i64` paise** and **`i128` half-up integer division** (`(num + den/2) / den`) so floating-point drift is impossible.
   - **10 sequential steps:** `(1)` Validate hard caps → `(2)` Base → `(3)` Modifiers → `(4)` Quantity → `(5)` Discount → `(6)` Taxable base → `(7)` Tax (`CGST + SGST` split or inter-state `IGST`) → `(8)` Charges (delivery, packaging, voluntary service charge) → `(9)` Optional rupee rounding → `(10)` Grand total & payment-legs balance verification (`payment_balanced`).
   - **Hard Business Caps (`ledger_math.rs`):**
     - Max order total: **₹10 Cr** (`10_000_000_000` paise)
     - Max cash entry: **₹1 Cr** (`1_000_000_000` paise)
     - Max lines per order: **50** · Max qty per line: **50** · Max modifiers per line: **10**
     - Max GST ceiling: **28.00%** (`2_800` bps)
4. **POS Checkout & Order Flow (`views/pos.rs`):**
   - Menu grid and bill panel scroll independently inside the Register view.
   - Single-line cart rows keep item count compact; step 2 collects customer details (`+91` default country code, required 10-digit Indian mobile starting `6–9` via `normalize_bill_mobile`, or explicit 8–15 digit international code). Also supports **`Draft`** (hold unpaid bill in `state.draft_bills` to resume or settle later by Cash/UPI) and **without-details quick bill generation** (`place_order_without_details`).
   - **Online Orders Queue:** Consolidates incoming QR Menu and WhatsApp orders with unaccepted badge count and filters (`New`, `Accepted`, `Paid`, `Delivered`). Enforces the **payment-before-delivery lockstep** (no delivery without payment) and automatically pushes accepted orders to Kitchen KDS.
   - Disabled channels/modes (from `OutletCapabilities`) are hidden automatically across POS, bills, and menus.

---

### 2.2 3-State Order Lifecycle, UUIDv7 & GST Rule 46 Sequencing

**Source:** `bhojantra-core/src/ledger_math.rs`

1. **Three Independent State Axes (`OrderLifecycle`):**
   - `acceptance`: `Pending` / `Accepted` / `Cancelled`
   - `kot`: `NotSent` / `Preparing` / `Ready` / `Served`
   - `billing`: `Unpaid` / `Paid` / `PartiallyRefunded` / `Refunded`
2. **Optimistic Concurrency Control (CAS):** Every transition takes `expected_version`. If `self.version != expected_version`, it returns `LifecycleError::VersionConflict` (maps to HTTP `409 Conflict`), preventing double-clicks or two terminals from overwriting each other. Successful transitions increment `version`.
3. **Transition Guards:**
   - Moving KOT to `Preparing` / `Ready` / `Served` latches `confirm_started = true`.
   - `CancelBlockedAfterStart`: Cancelling after kitchen start fails unless `manager_override == true`.
   - `BillRequiresPaidOrIssued`: Refunds are blocked unless billing is already `Paid` or `PartiallyRefunded`.
4. **Time-Sortable Primary Keys:** Pure-Rust RFC 9562 **UUIDv7** (`format_uuid_v7`, `new_uuid_v7`) embeds a 48-bit Unix millisecond timestamp + monotonic atomic sequence + SHA-256 entropy.
5. **Cross-Midnight IST Rollover & FY Invoices:**
   - `business_date_ist(now_utc, cutoff_minutes)` shifts `UTC+05:30` backward by `cutoff_minutes` (default `180` = **03:00 IST rollover**) so late-night orders book onto the right business day.
   - `india_fy_code` computes Indian Financial Year (April → March, e.g., `2026-12-30` → `"2627"`).
   - `format_fy_invoice_no` emits GST Rule 46 sequential numbers (`BJ03-2627-000042`).
   - Offline orders receive temporary IDs (`TMP-BJ01-000007`) reconciled atomically when syncing back online.

---

### 2.3 Bills, Templates, Thermal ESC/POS & PDF-1.4 Engine

**Source:** `bhojantra-core/src/bill_template.rs`, `bhojantra-print/src/{escpos,pdf,transport,queue,agent}.rs`

1. **Unified CWC Bill Template (`CwcBillTemplateData`):**
   - Mirrors the email template layout across **WhatsApp text**, **HTML share/email**, and **PDF invoices**: brand header, greeting, payment status (`Paid by <method>` vs `Payment pending`), order number, mobile, outlet address/GSTIN, timestamp/order type, bulleted line items (`qty × name — ₹amount`), subtotal/discount/CGST/SGST/tax/tip/grand total, and chef notes.
   - `normalize_bill_mobile` enforces required mobile (`MOBILE_NUMBER_REQUIRED`) defaulting to `+91` (10-digit `6–9` rule).
2. **ESC/POS Thermal Engine (`escpos.rs`):**
   - Generates raw byte streams for receipts and KOT tickets: dynamic column alignment (`push_lr`, min width 24 chars), cash-drawer kick pulse, paper cut, `DUPLICATE` / `REPRINT` stamps, and **`GS v 0` (`1D 76 30 00`)** 1-bit monochrome raster bitmaps for logos/QR codes.
3. **Pure-Rust PDF-1.4 Tax Invoice Generator (`pdf.rs`):**
   - Zero external headless-browser dependency. Supports optional `harfrust` runtime TTF shaping for Unicode **Devanagari and `₹`**, `0.055` opacity watermark, and `PAID` / `VOID` / `DUPLICATE` stamps.
4. **Safe Transport & Print Queue (`transport.rs`, `queue.rs`, `agent.rs`):**
   - Validates LAN printer IP/port (`parse_safe_lan_printer_addr`), OS printer names, and serial/USB targets before dispatch; queues jobs persistently via `PrintQueue` so offline printers don't drop tickets.

---

### 2.4 Customer Memory Excel Workbook (`customers_memory.xlsx`)

**Source:** `bhojantra-core/src/customer_memory.rs`, `bhojantra-core/src/xlsx_io.rs`

- **Storage path:** `<AppData>/CampusWaliCoffee/customers_memory.xlsx` (macOS `~/Library/Application Support/...`, Windows `%APPDATA%\...`).
- **Columns (11):** `Mobile`, `CountryCode`, `Name`, `Address`, `OrderCount`, `TotalSpentINR`, `LastOrderDate`, `LastTracking`, `LastOrderType`, `LastItems` (up to 6 items summarized), `Notes`.
- **Upsert rules (`upsert_from_order`):**
  - Keyed by normalized `+{digits}` mobile (10-digit numbers normalize to `+91...`).
  - Increments `order_count` and adds `(total_amount + tip_amount)` in exact integer paise.
  - **Preservation rule:** Never overwrites an existing real name with blank or `"Walk-in Guest"`, and never wipes a saved address or note if the new order leaves them empty.
  - Moves the most recent customer to index `0` for recency-first recall.
- **Autocomplete (`search_matches`):** Requires ≥ 3 typed characters; matches phone digits OR case-insensitive name substring.
- **Safety:** Writes atomically via `.xlsx.tmp` → `rename`, uses CWE-1236 formula-injection escaping (`clean_cell_text` strips leading `'`), zero external Excel binaries needed.

---

### 2.5 Cash Counter & Immutable Reversal Ledger

**Source:** `bhojantra-core/src/math.rs`, `bhojantra-core/src/rbac.rs`

- **Formula (`cash_summary`):**
  ```text
  expected_cash = opening_cash + cash_sales + other_cash_in
                  - approved_expenses - approved_refunds - bank_deposits
  ```
- Only entries with `ApprovalStatus::Approved` affect expected cash; `Pending` entries increment `pending_count` for manager review.
- **Immutable Reversals:** History is never deleted. A `CashEntryKind::Reversal` with `reverses_entry_id = Some(target_id)` negates the exact effect of the original entry when approved, preserving a full audit trail.
- **Governance:** Only `Founder`, `Owner`, `Admin`, and `Manager` can approve cash or reverse payments, and **`NoSelf`** blocks Admin/Manager from approving their own entries.

---

### 2.6 Kitchen Display System (KDS)

**Source:** `bhojantra-ui/src/views/kds.rs`, `bhojantra-core/src/rbac.rs`

- **PIN Gate:** When `kds_pin_enabled` is true, locks behind the station token (`kds_url_token`) and PIN input.
- **3-Column Board:** `New` → `Preparing` → `Ready`, collapsing vertically into stacked cards below `BREAKPOINT_KDS_STACK` (`980 px`), with ≥ 48 px touch targets (`KDS_MIN_BTN_H`).
- **Queue Filters:** `All Queues`, `Kitchen`, and `Bar` (Bar hidden when `bar_station_enabled == false`), plus `Compact` toggle.
- **Course Fire/Hold & Watchdog:** Tracks per-course fire/hold state bitmask across `CourseKind::ALL`, shows a 60 s watchdog pill, and lets staff trigger a `Reprint Slip` stamped `REPRINT`.
- **Live Batch Totals:** Aggregates unready quantities across all non-voided `New` / `Preparing` tickets matching the active filter so chefs can batch-cook identical items.
- **Offline Alert:** Shows an explicit red offline banner when `state.online == false` while keeping cached tickets actionable.
- **Privacy Projection Invariant:** `rbac::KDS_FORBIDDEN_FIELDS` guarantees `unit_price`, `sub_total`, `total_amount`, `tax_amount`, `payment_method`, `customer_phone`, and `guest_phone` never reach KDS clients.

---

### 2.7 Menu Catalog & Localhost QR Ordering Server (`127.0.0.1:8788`)

**Source:** `bhojantra-ui/src/local_menu_server.rs`, `bhojantra-ui/src/views/catalog.rs`, `bhojantra-core/src/qr.rs`

- **Live Sync (`sync_from_products`):** Continuously mirrors `AppState` outlet info, GST settings (`gst_enabled`, `gst_rate`, `gst_split`, `gst_included`), paired WhatsApp digits, and item availability (`available`, `is_veg`, `price_paise`) into `LocalCatalogSnapshot`.
- **Built-in Pure-Rust HTTP Server:**
  - Binds `127.0.0.1:8788` (falls back to OS port `0` if busy).
  - Non-blocking accept loop (60 ms idle sleep) running on a background thread.
  - **3 routes:**
    - `GET /`, `/order`, `/menu` → Serves the responsive Campus Wali Coffee ordering page (`#2b0f09` / `#f08a5d` / `#fff3e6`, `₹` INR, required `+91` mobile input, live GST calculation, one-tap *"Order on WhatsApp"* link).
    - `GET /api/menu` → Returns live JSON catalog snapshot.
    - `POST /api/order` → Validates `+91` mobile & items, creates an `OrderRecord` (assigned sequential ID starting `5001`), pushes it into `incoming_orders_queue()` (drained by POS), renders CWC bill + PDF, and auto-shares via OpenWA.
- **QR Generation (`qr.rs`):** Pure-Rust ISO/IEC 18004 EC-Level-H encoder covering **Versions 1–13** (up to **177 bytes** payload) for PNG & SVG download and URL copy.

---

### 2.8 Unified WhatsApp / OpenWA Supervisor & Client

**Source:** `bhojantra-messaging/src/{supervisor,openwa,setup}.rs`, `bhojantra-ui/src/openwa_bridge.rs`

- **Zero-Manual-Setup Supervisor (`OpenWaSupervisor`):**
  1. Generates CSPRNG secrets (`API_MASTER_KEY`, `API_KEY_PEPPER`, `OPENWA_WEBHOOK_SECRET`) on first run using `/dev/urandom` (Unix) or `BCryptGenRandom` (Windows) and saves to `<AppData>/openwa/secrets.env` (`0600` perms on Unix; folder `0700`).
  2. Locates bundled **Node.js 22 LTS**, built OpenWA backend + dashboard, standalone **Python 3.12**, `openwa_client.py`, and MIT `LICENSE` (`OpenWaBundlePaths::is_complete`).
  3. Checks port availability (default **`127.0.0.1:2785`**); if occupied, enters `SupervisorPhase::PortInUse` with a suggested free port rather than crashing.
  4. Spawns OpenWA with `cwd = <AppData>/openwa`, forced loopback binding, **SQLite + local storage + Baileys engine** (no Redis, Postgres, or MinIO).
  5. Polls `/api/health/ready` (up to `90 s` timeout), captures last **60 log lines**, detects unexpected crashes with exit code, and cleanly terminates via `SIGTERM → grace wait → SIGKILL` on app quit.
  6. Hosts a **loopback-only webhook listener** keeping last **100** events, verifying raw-body **HMAC-SHA256** (`x-gateway-signature`) in constant time (`ct_eq`), and deduplicating via `WebhookDeduplicator` on `delivery.idempotencyKey`.
- **Rust HTTP Client (`OpenWaClient`):**
  - Strictly loopback-validated (`validate_sidecar_url` blocks non-localhost SSRF).
  - Covers `health_ready`, `exchange_browser_session` (dashboard cookie), `list_sessions`, `create_session`, `resolve_session_id_by_name`, `get_session_status`, `start_session`, QR pairing, send text, and send media/PDF (pure-Rust RFC 4648 Base64).
  - Includes timeouts, **idempotency keys**, limited duplicate-safe retries (`RetryPolicy`), and **rate limiting** (`min_gap_ms`, `max_per_hour`).
- **Auto-Setup & Runtime Detection (`setup.rs`):** Detects bundled Node 22 LTS (`>= 22.19`) and Python 3.12 first, falls back to OS paths, skips `npm ci` when pre-bundled, and surfaces live status inside `WhatsApp → External Setup`.
- **Tray & Window Integration (`openwa_bridge.rs`):** Keeps OpenWA alive in the OS tray (`NSStatusBar` / `Shell_NotifyIconW`) when the window closes, updates live tray status, and exposes explicit Quit.

---

### 2.9 WhatsApp In-Chat Ordering Bot (`BookingFsm`)

**Source:** `bhojantra-messaging/src/lib.rs`, `bhojantra-ui/src/openwa_bridge.rs`

Runs completely **in-chat with no external links required**, synced live from `AppState` (only available menu items, up to 11 poll options, active branch order types, GPS geofence, and last 80 orders for history lookup):

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> MenuShown : HI / HELLO / MENU / START
    MenuShown --> SelectingQty : Tap menu item poll
    SelectingQty --> SelectingOrderType : Enter quantity
    SelectingOrderType --> AwaitingLocation : Pick enabled order type
    AwaitingLocation --> AwaitingConfirm : GPS inside branch radius
    AwaitingConfirm --> Confirmed : Confirm order
    Confirmed --> Idle : Saved & pushed to Online Orders
    Idle --> HumanHandoff : AGENT
```

- **Global commands anytime:** `HISTORY` / `ORDERS` / `MY ORDERS` / `TRACK` returns the caller's real orders synced from `AppState`; `CANCEL` resets session back to `Idle`; `MENU` refreshes live availability (sold-out items immediately disappear).
- **Geofence Gate (`AwaitingLocation`):** Before confirming an order, asks the user to share their WhatsApp live/static location and verifies Haversine distance against `BranchGeofence` (`outlet_code`, `lat`, `lng`, `radius_m >= 25 m`).
- **Payment-before-delivery message:** Confirmed orders explicitly state `"Payable before delivery/pickup"` and feed directly into POS `Online Orders`.

---

### 2.10 Rotating Attendance QR, Geofencing & Anti-Spoofing

**Source:** `bhojantra-core/src/attendance_qr.rs`

- **Opaque 256-bit Token (`BJ-ATT:{43-char Base64URL}`):** Rotates every **30 seconds**; contains **zero** outlet ID, name, or staff PII inside the QR string.
- **Separate Geofence & Accuracy Gates:**
  - Outlet radius: default **100 m** (configurable **`25–500 m`**).
  - Max GPS accuracy: default **±50 m** (configurable **`10–150 m`**).
  - Optional polygon geofence: up to **50 vertices**, up to **150 m** accuracy.
  - Rejects null-island `(0, 0)`, NaN/Inf, out-of-range coordinates, or unconfigured outlets with distinct error codes (`ATT_GEO_NOT_CONFIGURED`, `ATT_GEO_INVALID`, `ATT_GEO_INACCURATE`, `ATT_GEO_TOO_FAR`, `ATT_MOCK_SUSPECTED`).
- **Impossible-Travel Anti-Spoof:** Flags movement faster than **`33.33 m/s` (120 km/h)** over **`>= 500 m`** within a **`30-minute`** window between scans.
- **Midnight-Crossing Shift Handling:** Post-midnight check-outs within **`180 min` (3 hours)** after a night shift ends attach to the prior open shift row instead of creating an orphan record.
- **Offline Replay Bounds:** Rejects timestamps more than **`+120 s`** in the future, older than **`14 days`**, or shifts exceeding **`24 hours`**.
- **Device Binding & Rate Limiting:** Tracks registered device via `bj_att_dev` cookie / `x-bj-att-device` header (1-year max age); strictly higher roles required to change registered devices or submit manual entries (`NoSelf`).

---

### 2.11 4-Step Onboarding Wizard & Universal RFC 6238 2FA Core

**Source:** `bhojantra-ui/src/views/onboarding.rs`, `bhojantra-ui/src/views/totp_qr_ui.rs`, `bhojantra-core/src/security.rs`

- **4 Wizard Steps:**
  1. **`1. Profile & Mode`** — Outlet details, service preset (Dine-In, Takeaway, Both, Cloud Kitchen, Café & Bar, Hotel), optional GST toggle & `%` rule.
  2. **`2. 2FA Security (QR)`** — **Hard gate:** Blocks clicking Step 3/4 tabs, `Continue`, or `Save & Launch` until the user scans the QR and verifies a live 6-digit code (**exempt:** Waiter/`OrderTaker` and Kitchen/`Chef`).
  3. **`3. Tools & Options`** — Full matrix of all **34 `OutletCapabilities`** across 6 groups.
  4. **`4. Review & Launch`** — Summary confirmation before launching the workspace.
- **TOTP Cryptographic Core (`security.rs`):**
  - Pure-Rust FIPS 180-4 **SHA-1** + **HMAC-SHA1** + **Base32** encode/decode + OS CSPRNG secrets.
  - Emits standard `otpauth://totp/...&algorithm=SHA1&digits=6&period=30` URIs compatible with Google Authenticator, Microsoft Authenticator, Apple Passwords, and Authy.
  - Renders a crisp `#000`/`#FFF` QR code with 4-module quiet zone, secret rotation anytime, and live 30-second countdown.
  - Constant-time byte comparison (`ct_eq`) protects all signatures and tokens against timing attacks; Razorpay webhooks verify `X-Razorpay-Signature` with **HMAC-SHA256** (min 8-byte secret).

---

### 2.12 Offline Micro-LLM & Formant Voice Callout Engine

**Source:** `bhojantra-micro-llm/src/{lib,transformer,voice,hardware}.rs`

- **Zero-Download Embedded Models (`include_bytes!`):** Compiled straight into desktop/mobile binaries so AI works out-of-the-box offline:
  - `stories260K.bin` (1.0 MB) + `tok512_stories.bin` (6.1 KB)
  - `tokenizer.bin` (424 KB, 32k Llama2 vocab) + `tokenizer.model` (488 KB)
  - `load_embedded_default_model()` restores defaults anytime; `resolve_safe_model_path()` blocks directory traversal when loading custom local `.bin` models.
- **Golden Determinism Self-Test:** `run_synthetic_self_test()` verifies prompt `"Once upon a time"` over 48 steps matches `STORIES260K_GOLDEN_OUTPUT` deterministically.
- **Voice Callout Synthesizer (`voice.rs`):**
  - Outputs **22,050 Hz** mono PCM WAV audio without cloud TTS APIs.
  - Applies **8 café respellings** before synthesis (`₹` → `"rupees "`, `INR` → `"rupees"`, `UPI` → `"you pee eye"`, `KOT` → `"kay oh tee"`, `KDS` → `"kitchen screen"`, `CWC` → `"campus wali coffee"`, `ONLINE` → `"on line"`, `ZERO` → `"zeero"`).
  - Splits sentences into clauses ≤ **75 characters**.
  - **7 Built-in Voice Presets:** `Clear Counter`, `Classic Bot`, `Little Automaton`, `Bright Sprite`, `Deep Host`, `Warm Elder`, `Cosmic Signal` (custom speed, pitch, throat, mouth formants).
- **Hardware & MCU Scanner (`hardware.rs`):** Lists `MCU_BUDGET_SPECS` and scans connected serial ports (`scan_serial_ports`).

---

### 2.13 Desktop Shell, Liquid Glass & Animated Wallpaper Engine

**Source:** `bhojantra-ui/src/shell/{mod,glass,wallpaper,window_mgr,dock,drawer}.rs`

- **Optical Liquid Glass (`glass.rs`):**
  - Calibrated tint curve maps the Settings solidity slider (`0.25..=0.95`, default **`0.70`**) smoothly — at `0.70`, dark mode tint alpha is `~0.27` (true translucent glass) and light mode is `~0.47` (airy frosted crystal).
  - Samples the wallpaper's pre-blurred texture using exact screen-to-UV coordinates (`GlassBackdrop::uv_for`), paints radial edge bevel refraction (inspired by `liquidGL` `WEBGPU_LENS_WGSL`, MIT) + multi-layer shadow. Falls back gracefully if GPU shader/backdrop is absent.
- **Animated Wallpaper Engine (`wallpaper.rs`):**
  - Resolves `wallpaper_qhd/frame_000.jpg` from macOS `Contents/Resources/` or Windows sibling folder; plays **12 fps × 120 frames (`83 ms` delay, ~10 s)** once into a static high-res hero, updating **one single GPU `TextureHandle`** in place (minimal VRAM).
  - Supports `AnimatedDefault`, `StaticGradient`, and `CustomFile` (GIF/PNG/JPEG), plus embedded GIF fallback (`include_bytes!`).
  - Idle CPU stays near zero: schedules **exactly one repaint** per frame delay (or once per clock minute when paused/static).
- **Shell Persistence & Strict Role Enforcement (`shell/mod.rs`):**
  - Saves dock prefs, glass solidity, wallpaper mode, z-order, and window geometry atomically to `desktop_shell.json` (`400 ms` debounce).
  - Auto-heals `"enabled": false` on disk so the app can never revert to the legacy Classic UI.
  - On runtime role switch, immediately closes/sleeps every window disallowed for the new role, prunes `z_order`, and resets `active_app` if needed.

---

### 2.14 Zero-Data-Loss Atomic Persistence & Recovery

**Source:** `bhojantra-core/src/persistence.rs`

- **Schema:** `PersistedEnvelope` (`schema_version = 1`, `app_version`, `saved_unix`, `data: PersistedAppData`) where **every field is `Option<T>` with `#[serde(default)]`**, so upgrades preserve all old records while new fields initialize cleanly to defaults.
- **Write Protocol:** Writes `app_state.json.tmp` → calls `sync_all()` → rotates previous primary to `app_state.json.bak` → atomic `rename` to `app_state.json`.
- **Self-Healing & Upgrade Safety:**
  - If `app_state.json` is corrupt/truncated, automatically recovers from `app_state.json.bak`.
  - On cross-version upgrade, snapshots `app_state.v<old>.bak.json` before overwriting.
- **Lifecycle:** Loads at startup, autosaves every **20 seconds**, and saves on clean exit (`Drop`). Transient UI state (passwords, PIN inputs, open modals, toasts) and `&'static str` alerts are intentionally excluded.
- **Storage Locations (strictly outside install folders):**
  - macOS: `~/Library/Application Support/CampusWaliCoffee/app_state.json`
  - Windows: `%APPDATA%\CampusWaliCoffee\app_state.json`
  - Linux: `$XDG_CONFIG_HOME/CampusWaliCoffee/app_state.json`
  - Android: `context.getFilesDir()/app_state.json`

---

### 2.15 Kiosk Lockdown (14 Policies) & App Profile URL Gate

**Source:** `bhojantra-core/src/kiosk_lockdown.rs`, `bhojantra-core/src/app_suite.rs`

- **14 Lockdown Policies** (applied with confirmation dialog before locking):
  1. Disable Change Password
  2. Disable Lock Workstation (`Win+L`)
  3. Disable Sign Out / Log Off
  4. Disable Task Manager (`Ctrl+Shift+Esc`)
  5. Disable User Power Menu
  6. Disable Chrome Notifications
  7. Disable Add / Find Printer
  8. Disable VMware VDM Shade Overlay
  9. Disable Fast User Switching
  10. Disable Machine Power Options
  11. Disable Ease of Access (`Utilman`)
  12. Disable Network Selection UI
  13. Disable Remote Desktop (RDP)
  14. Pause Windows Update (`wuauserv`)
- **Kitchen Launch URL Gate (`app_suite.rs`):** Extracts an `8–128` char token from `/kds/<token>`, `?token=<token>`, or raw token, hashes it with **SHA-256**, and compares in **constant time (`ct_eq`)** against allowed hashes so revoked URLs immediately stop working.

---

### 2.16 Service Hub & Isolated Open-Source Adapters

**Source:** `native/adapters/service_hub.py`, `native/adapters/docker-compose.all.yml`

All third-party integrations remain isolated outside core Rust binaries over loopback HTTP/REST or IPC:

| Adapter | License | Runtime / Role |
|---|---|---|
| **`openwa/`** | MIT | Bundled directly with **Node.js 22 LTS (`v22.24.0`) + Python 3.12 + SQLite + Baileys** in macOS & Windows installers |
| **`micro-llm/`** | MIT | Model weights/tokenizers embedded inside Rust binary (`bhojantra-micro-llm`) |
| **`seb-lockdown/`** | Original license preserved | Lockdown policy contract reference |
| **`smart-attendance/`** | Original license preserved | Face/QR attendance integration |
| **`erpnext/`** | GPL v3* | Optional Docker Compose accounting/ERP sidecar |
| **`hrms/`** | GPL v3* | Optional Docker Compose HR & payroll sidecar |
| **`ury/`** | AGPL v3* | Optional Docker Compose restaurant ERP sidecar |
| **`orderrestro/`** | AGPL v3* | Optional Docker Compose ordering sidecar |

*\*Copyleft source-disclosure obligations apply if redistributed or offered over a network (AGPL v3). Full attribution in `native/THIRD_PARTY_NOTICES.md`.*

---

## 3. Complete Inventory & Reference Tables

### 3.1 Platform Targets & App Profiles

| Platform / Flavor | Package / Bundle ID | Allowed Roles |
|---|---|---|
| macOS Desktop (`apps/macos`) | `restr.agrigence.in` | All roles (filtered by role at runtime) |
| Windows Desktop (`apps/windows`) | `restr.agrigence.in` | All roles (exact macOS parity) |
| Android — Founder | `restr.agrigence.in.founder` | Founder, Owner, Admin |
| Android — Staff | `restr.agrigence.in.staff` | Manager, Accountant, Auditor, Biller, Order Taker, Chef, Employee |
| Android — Attendance | `restr.agrigence.in.attendance` | All 10 roles |
| Android — Kitchen | `restr.agrigence.in.kitchen` | Chef, Manager, Admin, Owner, Founder *(URL-gated)* |

### 3.2 All 12 Registered Desktop Apps

| # | App (`id`) | Dock? | Allowed Roles | Sidebar Sub-Tools |
|---:|---|:---:|---|---|
| 1 | **POS** (`pos`) | Yes | Founder, Owner, Admin, Manager, Biller, Order Taker | Register, Orders & Bills, Cash Counter, Draft Bills, Online Orders |
| 2 | **Kitchen** (`kitchen`) | Yes | Founder, Owner, Admin, Manager, Chef | Live KDS, Orders Queue |
| 3 | **Menu & QR** (`menu_qr`) | Yes | Founder, Owner, Admin, Manager, Biller, Order Taker | Menu Catalog, Branch QR Menu, Tables & Rooms*, Inventory* |
| 4 | **Bills** (`bills`) | Yes | Founder, Owner, Admin, Accountant, Auditor, Manager, Biller | All Bills, Reports, Cash Counter |
| 5 | **WhatsApp** (`whatsapp`) | Yes | Founder, Owner, Admin, Manager | WhatsApp (OpenWA), Email & SMS, External Setup, AI Chatbot |
| 6 | **Attendance** (`attendance`) | Yes | Founder, Owner, Admin, Manager | Staff & Shifts, HR & Payroll |
| 7 | **Kiosk** (`kiosk`) | Yes | Founder, Owner, Admin | Lockdown Rules (14 policies) |
| 8 | **Services** (`services`) | Yes | Founder, Owner, Admin, Manager | Local Stack, Micro-LLM |
| 9 | **Settings** (`settings`) | Yes | All 10 roles *(panes role-gated)* | 16 System Settings panes |
| 10 | **Accounts** (`accounts`) | Yes | Founder, Owner, Admin, Accountant, Auditor, Manager | Finance & P&L, Reports, Franchise* |
| 11 | **HR** (`hr`) | Yes | Founder, Owner, Admin, Manager | HR & Payroll, Staff Portal |
| 12 | **Workspace** (`workspace`) | *Hidden* | All 10 roles *(each pane role-gated)* | Overview, Founder Hub (27 tools), Inventory, Tables & Rooms, Cash Counter, Ops & Approvals, Reports, Franchise, Staff Portal |

*\*Capability/visibility-gated.*

### 3.3 All 27 Founder / Owner Tools & API Endpoints

| Group | Tool | Endpoint | Group | Tool | Endpoint |
|---|---|---|---|---|---|
| **WORKSPACE** | Overview | `/v1/dashboard/summary` | **FINANCE** | Royalties | `/v1/franchise/royalties` |
| | Role views | `/v1/founder/role-views` | | Payroll summary | `/v1/hr/payroll-runs` |
| **OPERATIONS** | Approvals | `/v1/ops/approvals/inbox` | **ADMIN** | Staff & roles | `/v1/hr/employees` |
| | Cash counter | `/v1/cash/entries` | | Outlets | `/v1/outlets` |
| | Daily sheets | `/v1/founder/daily-sheets` | | Staff Accounts | `/v1/founder/staff-accounts` |
| | Daily ops & R2 | `/v1/founder/daily-ops` | | Staff Requests | `/v1/founder/staff-requests` |
| | Menu & stock | `/v1/catalog/items` | | HR & payroll runs | `/v1/hr/payroll-runs` |
| | SOP tasks | `/v1/ops/tasks` | | Control center | `/v1/founder/control-center` |
| | Outlet audits | `/v1/founder/outlet-audits` | | Receipt branding | `/v1/founder/receipt-branding` |
| | Staff attendance | `/v1/hr/attendance-logs` | | Audit log | `/v1/audit/logs` |
| | Agreements | `/v1/founder/agreements` | | Backups & R2 | `/v1/founder/backups/r2-status` |
| **FINANCE** | Finance & P&L | `/v1/finance/pnl` | | Devices | `/v1/founder/devices` |
| | Sales report | `/v1/reports/sales` | | My Profile | `/v1/founder/profile` |
| | | | **ONBOARDING** | Onboarding Records | `/v1/founder/onboarding-records` |

### 3.4 All 16 System Settings Panes

- **Personal (all 10 roles):** `Appearance`, `Wallpaper`, `Notifications`, `Language`, `About & Support`, `Dock`
- **Operational (Founder, Owner, Admin, Manager):** `General`, `Modules & Opt-In`, `Tax & GST`, `Printing`, `Digital Menu`, `AI & Voice`, `Service Hub`
- **Security / Admin (Founder, Owner, Admin):** `Security & Roles`, `Kiosk Lockdown`, `Backups`

### 3.5 Role-by-Role Permissions Matrix (10 Roles)

| Role | Rank | Multi-Outlet? | 2FA? | Cash / Reverse Pay | Lock Period | Backups | Core Shell Apps |
|---|:---:|:---:|:---:|:---:|:---:|:---:|---|
| **Founder** | 100 | Global | Yes | Yes *(self ok)* | Yes | Yes | All 12 apps + 27 Founder tools + all Settings |
| **Owner** | 100 | Global | Yes | Yes *(self ok)* | Yes | Yes | All 12 apps + 27 Founder tools + all Settings |
| **Admin** | 80 | Multi *(assigned)* | Yes | Yes *(`NoSelf`)* | No | Yes | All 12 apps + 27 Founder tools + all Settings |
| **Accountant** | 50 | Multi *(assigned)* | Yes | No | Yes | No | Bills, Accounts, Personal Settings |
| **Auditor** | 45 | 1 branch | Yes | No | No | No | Bills, Accounts, Personal Settings |
| **Manager** | 40 | Multi *(assigned)* | Yes* | Yes *(`NoSelf`)* | No | No | POS, Kitchen, Menu & QR, Bills, WhatsApp, Attendance, Services, Accounts, HR, Personal + Operational Settings |
| **Biller** | 20 | 1 branch | Yes | No | No | No | POS, Menu & QR, Bills, Personal Settings |
| **Order Taker** | 20 | 1 branch | **Exempt** | No | No | No | POS, Menu & QR, Personal Settings |
| **Chef (KDS)** | 20 | 1 branch | **Exempt** | No | No | No | Kitchen, Personal Settings |
| **Employee** | 10 | 1 branch | Yes | No | No | No | Workspace (`Staff Portal`), Personal Settings |

*\*Default `RbacPolicy::manager_requires_2fa = true`, `admin_is_outlet_scoped = true`, `manager_can_edit_menu = true`.*

### 3.6 Service Mode Presets (6) & `OutletCapabilities` (34 Toggles)

- **6 Presets:** `DineInOnly`, `TakeawayOnly`, `DineInAndTakeaway`, `CloudKitchen`, `CafeAndBar`, `HotelFullSuite`
- **34 `OutletCapabilities` Toggles across 6 Groups:**
  1. **Service Channels (5):** `dine_in_enabled`, `takeaway_enabled`, `pickup_points_enabled`, `delivery_enabled`, `room_service_enabled` *(invariant: ≥ 1 always stays enabled)*
  2. **Floor, Reservations & Self-Ordering (5):** `tables_floor_plan_enabled`, `table_seating_pin_enabled`, `qr_digital_menu_enabled`, `qr_email_otp_enabled`, `guest_rooms_enabled`
  3. **Kitchen & Bar Ops (5):** `kds_enabled`, `bar_station_enabled`, `course_fire_waiter_slip_enabled`, `thermal_printing_enabled`, `auto_86_valve_enabled`
  4. **Billing, Payments & Tax (7):** `cashbooks_enabled`, `split_bill_merge_enabled`, `tips_enabled`, `coupons_discounts_enabled`, `online_payments_enabled`, `aggregators_enabled`, `gst_cgst_sgst_enabled`
  5. **Inventory, Finance & Multi-Outlet (5):** `inventory_recipes_enabled`, `suppliers_po_enabled`, `stock_transfers_enabled`, `finance_accounting_enabled`, `franchise_royalties_enabled`
  6. **Staff, Security & Integrations (7):** `attendance_qr_geo_enabled`, `hr_payroll_enabled`, `staff_onboarding_kyc_enabled`, `totp_2fa_enabled`, `email_sms_receipts_enabled`, `messaging_gateway_enabled` *(desktop-only)*, `sheets_sync_enabled`

### 3.7 All 111 App Drawer Icons

- **Core Icons (12):** `app`, `pos`, `kitchen`, `menu_qr`, `bills`, `whatsapp`, `attendance`, `kiosk`, `services`, `settings`, `accounts`, `hr`
- **Founder · Workspace (2):** `overview`, `role_views`
- **Founder · Operations (9):** `approvals`, `cash_counter`, `daily_sheets`, `daily_ops_r2`, `menu_stock`, `sop_tasks`, `outlet_audits`, `staff_attendance`, `agreements`
- **Founder · Finance (4):** `finance_pnl`, `sales_report`, `royalties`, `payroll_summary`
- **Founder · Admin (11):** `staff_roles`, `outlets`, `staff_accounts`, `staff_requests`, `hr_payroll_runs`, `control_center`, `receipt_branding`, `audit_log`, `backups_r2`, `devices`, `my_profile`
- **Founder · Onboarding (1):** `onboarding_records`
- **POS · Core / Floor / Ops / Checkout / Modes (11):** `pos_suite`, `orders`, `catalog`, `tables_rooms`, `inventory`, `franchise`, `staff_portal`, `split_bill`, `coupons`, `tips`, `delivery_dispatch`
- **Tables · Tabs (4):** `dining_tables`, `guest_rooms`, `pickup_points`, `qr_log`
- **Kitchen / KDS (3):** `kds_bar`, `kds_all_queues`, `thermal_kot`
- **Inventory · Tabs (5):** `stock_expiry`, `stock_transfers`, `suppliers`, `purchase_orders`, `stock_movements`
- **Finance · Tabs (5):** `budgets`, `payables_ar`, `period_locks`, `expense_types`, `erp_adapter`
- **Reports · Tabs (2):** `gst_report`, `stock_expiry_alerts`
- **Franchise · Tabs (2):** `franchise_partners`, `franchise_leads`
- **Staff · Tabs (5):** `shift_qr`, `blind_cash`, `leaves_payslips`, `onboarding_kyc`, `pin_devices`
- **HR · Tabs (5):** `hr_directory`, `hr_shifts_leaves`, `hr_warnings`, `hr_invites_kds`, `hr_reports`
- **Attendance · App (1):** `face_enroll`
- **Auth · Screens (4):** `auth_login`, `auth_pin`, `auth_two_factor`, `auth_invite`
- **Comms · System / Tabs (4):** `comms`, `comms_templates`, `comms_outbox`, `comms_alerts`
- **Ops · Tab (1):** `realtime_feed`
- **QR · Ordering (2):** `whatsapp_orders`, `localhost_qr`
- **Integrations (5):** `sheets_sync`, `razorpay_upi`, `email_smtp`, `sms_alerts`, `firebase_auth`
- **Settings · Tabs (11):** `modules_optin`, `general_settings`, `appearance`, `tax_currency`, `printing`, `digital_menu`, `security_roles`, `languages_rtl`, `micro_llm`, `backups`, `help_support`
- **Services & Kiosk (2):** `service_hub`, `kiosk_lockdown_rules`

### 3.8 Backend Server Modules (82 files / 76 route modules)

- **Core / Runtime (6):** `main.rs`, `config.rs`, `auth.rs`, `backends.rs`, `backup.rs`, `outbox.rs`
- **Orders, Billing & Menu (16):** `billing_orders_routes`, `order_stages_ext_routes`, `order_pricing_ext_routes`, `order_cancel_ext_routes`, `coupons_promos_ext_routes`, `pay_at_outlet_policy_routes`, `menu_categories_routes`, `menu_items_routes`, `menu_rules_routes`, `modifiers_routes`, `pause_allergens_ext_routes`, `customers_ext_routes`, `aggregator_ext_routes`, `smart_suggestions_routes`, `course_watchdog_ext_routes`, `bar_ml_ext_routes`
- **Floor, Kitchen, Rooms & Printing (11):** `kitchen_floor_bar_rooms_routes`, `kds_display_ext_routes`, `kot_tickets_ext_routes`, `tables_pin_ext_routes`, `table_ops_ext_routes`, `guest_rooms_ext_routes`, `pickup_points_ext_routes`, `reservations_ext_routes`, `qr_dining_ext_routes`, `print_qr_routes`, `printers_pdf_qr_ext_routes`
- **Inventory & Procurement (8):** `stock_suppliers_routes`, `ingredients_ext_routes`, `suppliers_ext_routes`, `po_grn_ext_routes`, `stock_transfers_ext_routes`, `stock_costing_ext_routes`, `stock_alerts_ext_routes`, `reorder_reconcile_ext_routes`
- **Finance, Tax, Cash & Franchise (13):** `accounts_franchise_routes`, `finance_ops_ext_routes`, `double_entry_ext_routes`, `pnl_ext_routes`, `period_locks_ext_routes`, `settlement_ledger_ext_routes`, `counters_dayclose_ext_routes`, `cash_franchise_einvoice_ext_routes`, `gst_reports_routes`, `sales_reports_routes`, `expense_reports_routes`, `assets_ext_routes`, `tax_rules_ext_routes`
- **HR, Staff, Attendance & Security (12):** `hr_ops_routes`, `hr_staff_ext_routes`, `hr_lifecycle_ext_routes`, `outlet_attendance_qr_routes`, `face_and_suite_routes`, `staff_portals_ext_routes`, `founder_tools_ext_routes`, `ops_inbox_tasks_outlets_ext_routes`, `dashboard_live_routes`, `audit_log_routes`, `dpdp_routes`, `signed_links_routes`
- **Integrations, AI, Sync & Phase Bundles (16):** `messaging_ops_routes`, `micro_llm_routes`, `services_hub_routes`, `integrations_ext_routes`, `offline_sync_ext_routes`, `backup_ops_routes`, `excel_io_routes`, `safe_csv_routes`, `settings_print_ext_routes`, `ui_manifest_ext_routes`, `utilities_ext_routes`, `phase3_routes`, `phase4_routes`, `phase5_routes`, `phase6_routes`, `phase7_routes`

### 3.9 Release Artifacts (`v1.1.0`)

| Artifact | Size | Contents |
|---|---:|---|
| `BHOJANTRA-1.1.0-arm64.dmg` | 241M | Retina HiDPI styled macOS DMG (OpenWA + Node 22 + Python 3.12 + Micro-LLM + QHD→4K wallpaper) |
| `BHOJANTRA-Setup-1.1.0-x64.exe` | 180M | Single-file Inno Setup 6 Windows installer (`PrivilegesRequired=lowest`, branded banner, `%APPDATA%` preserved) |
| `BHOJANTRA-1.1.0-windows-x64.zip` | 255M | Portable Windows suite + branded one-click `INSTALL_BHOJANTRA.cmd` + WinForms PNG splash |
| `BHOJANTRA-1.1.0-windows-x64.exe` | 32M | Standalone Windows executable with embedded Micro-LLM defaults |
| `BHOJANTRA-All-In-One-Bundle-1.1.0-windows-x64.zip` | 547M | Setup `.exe` + portable suite + full source code + branded `INSTALL_ALL.cmd` + `BUILD_AND_RUN_SOURCE.cmd` |
| Android APKs *(via `scripts/build_android_apks.sh`)* | — | 4 flavors: `founder`, `staff`, `attendance`, `kitchen` under `restr.agrigence.in.*` |
