<p align="center">
  <img src="docs/images/bhojantra-logo.png" alt="BHOJANTRA by Agrigence" width="680" />
</p>

<h3 align="center">Unified Native Hospitality &amp; Restaurant Operations Suite</h3>
<p align="center">
  Built in <b>Rust</b> &amp; <b>Java</b> for <b>macOS</b>, <b>Windows</b>, and <b>Android</b> — zero WebView wrappers, zero cloud lock-in, full offline-first workflows.
</p>

<p align="center">
  <a href="https://github.com/anksarvesh-lgtm/bhojantra/releases/tag/v1.1.0"><img alt="Release v1.1.0" src="https://img.shields.io/badge/release-v1.1.0-E9722E?style=for-the-badge" /></a>
  <a href="https://github.com/anksarvesh-lgtm/bhojantra/actions/workflows/release-windows.yml"><img alt="Windows CI" src="https://img.shields.io/github/actions/workflow/status/anksarvesh-lgtm/bhojantra/release-windows.yml?label=Windows%20Build&style=for-the-badge" /></a>
  <img alt="Targets" src="https://img.shields.io/badge/targets-macOS%20%7C%20Windows%20%7C%20Android-1F7A5C?style=for-the-badge" />
  <img alt="Languages" src="https://img.shields.io/badge/core-Rust%20%7C%20Java%20%7C%20C%2B%2B-35608F?style=for-the-badge" />
</p>

---

## Downloads (`v1.1.0`)

Pre-built native apps are available on the [GitHub Releases page](https://github.com/anksarvesh-lgtm/bhojantra/releases/tag/v1.1.0):

| Platform | File | Notes |
| :--- | :--- | :--- |
| **macOS (`arm64`)** | [`BHOJANTRA-1.1.0-arm64.dmg`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-1.1.0-arm64.dmg) | Ad-hoc signed Apple Silicon bundle with animated wallpaper & OpenWA sidecar |
| **Windows (`x64` Installer)** | [`BHOJANTRA-Setup-1.1.0-x64.exe`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-Setup-1.1.0-x64.exe) | **Recommended single-file setup `.exe`** — installs everything (app, server, print agent, OpenWA, Node, Python, Local AI, QHD wallpaper, Desktop & Start Menu shortcuts, uninstaller) with no admin prompt |
| **Windows (`x64` Portable)** | [`BHOJANTRA-1.1.0-windows-x64.zip`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-1.1.0-windows-x64.zip) | Complete portable suite zip (~252 MB): extract once and run `BHOJANTRA.exe` |
| **Windows (`x64` Core Only)** | [`BHOJANTRA-1.1.0-windows-x64.exe`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-1.1.0-windows-x64.exe) | Standalone desktop binary only (without OpenWA, Node, Python, server, print agent, or QHD wallpaper) |
| **Android — Founder** | [`BHOJANTRA-Founder-debug.apk`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-Founder-debug.apk) | `arm64-v8a` + `x86_64`, debug-signed |
| **Android — Staff** | [`BHOJANTRA-Staff-debug.apk`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-Staff-debug.apk) | `arm64-v8a` + `x86_64`, debug-signed |
| **Android — Attendance** | [`BHOJANTRA-Attendance-debug.apk`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-Attendance-debug.apk) | Includes on-device `MobileFaceNet-192` TFLite face enrollment |
| **Android — Kitchen** | [`BHOJANTRA-Kitchen-debug.apk`](https://github.com/anksarvesh-lgtm/bhojantra/releases/download/v1.1.0/BHOJANTRA-Kitchen-debug.apk) | Dedicated KDS queue APK (`arm64-v8a` + `x86_64`) |

> **Security Note:** On macOS, because the DMG is ad-hoc signed rather than Apple Developer ID notarized, right-click the app and choose **Open** (or run `xattr -dr com.apple.quarantine /Applications/BHOJANTRA.app`). On Windows, if SmartScreen warns about an unrecognized publisher, click **More info → Run anyway** (the installer is unsigned). On Android, APKs are debug-signed for sideloading.

---

## Screenshots

| Clean Desktop Shell & Role-Filtered Dock | Liquid Glass App Drawer (A–Z Tools) |
| :---: | :---: |
| ![Clean Desktop Shell](docs/screenshots/desktop-founder.png) | ![Liquid Glass App Drawer](docs/screenshots/app-drawer.png) |

| Point of Sale (Split Scroll, Drafts & Online Orders) | Kitchen Display System (Courses & Watchdog) |
| :---: | :---: |
| ![Point of Sale](docs/screenshots/pos.png) | ![Kitchen Display System](docs/screenshots/kitchen.png) |

| Menu Catalog (Role-Gated Edit & Live Availability) | Orders & Billing (Mandatory +91 & GST/PDF) |
| :---: | :---: |
| ![Menu Catalog](docs/screenshots/menu-qr.png) | ![Orders & Billing](docs/screenshots/bills.png) |

| System Settings — Founder (All 16 Panes) | System Settings — Chef (6 Personal Panes Only) |
| :---: | :---: |
| ![Settings Founder](docs/screenshots/settings-founder.png) | ![Settings Chef](docs/screenshots/settings-chef.png) |

---

## Quick Clone & Start

### macOS / Linux (`zsh` / `bash`)

```bash
git clone https://github.com/anksarvesh-lgtm/bhojantra.git
cd bhojantra
cargo test -p bhojantra-core -p bhojantra-messaging -p bhojantra-micro-llm -p bhojantra-print
cargo run --release -p bhojantra-macos
```

### Windows Command Prompt (`cmd.exe`)

```cmd
git clone https://github.com/anksarvesh-lgtm/bhojantra.git
cd bhojantra
cargo test -p bhojantra-core -p bhojantra-messaging -p bhojantra-micro-llm -p bhojantra-print
cargo build --release -p bhojantra-windows -p bhojantra-server -p bhojantra-print
target\release\bhojantra-windows.exe
```

### Windows PowerShell

```powershell
git clone https://github.com/anksarvesh-lgtm/bhojantra.git
cd bhojantra
cargo build --release -p bhojantra-windows -p bhojantra-server -p bhojantra-print
.\target\release\bhojantra-windows.exe
```

> **Single-branch repository:** Everything lives exclusively on **`main`** — just clone once and start building immediately.

> **Prerequisites for building from source:** [Rust (stable)](https://rustup.rs/) with C/C++ build tools (Xcode CLT on macOS, MSVC Build Tools on Windows). For Android APKs, also install JDK 17+, Gradle, Android SDK 36, NDK `26.1.10909125`, and Rust Android targets (`rustup target add aarch64-linux-android x86_64-linux-android`).

---

## Key Features

- **macOS 27–Inspired Desktop Shell:** Floating Liquid Glass menu bar, resizable magnifying Dock (default `28 px`, `1.75×` zoom), searchable App Drawer, `Ctrl/Cmd + F` fullscreen toggle, auto-arrange tiling, persistent window state, and clean Desktop boot (no forced POS popup for every role).
- **Strict 10-Role Governance & Branch Limits:**
  - **Multi-branch (`all` + every outlet):** `Founder`, `Owner`, `Admin`, `Manager` (handles HR & attendance capture), `Accountant`
  - **1-branch limit (locked to assigned outlet):** `Auditor`, `Biller`, `Order Taker`, `Chef`, `Employee`
  - Disallowed apps, tools, and System Settings panes are hidden and put to sleep automatically on startup and role switch.
- **POS, Online Orders & Kitchen Sync:**
  - Separate independent menu & bill scrolling, single-line bill rows, persistent **Draft Bills**, and mandatory `+91`-default customer mobile validation.
  - Sequential online order workflow (**New → Accepted → Paid → Delivered**) enforcing **payment before delivery** and auto-firing accepted orders straight into KDS `Preparing` + KOT printing.
  - Optional GST toggle & percentage rate rules (CGST/SGST split, inclusive/exclusive, `BILL OF SUPPLY` when GST is off).
  - Pure-Rust `.xlsx` customer memory sheet, customer order history tracking, and CWC-styled WhatsApp/HTML/PDF bills.
- **Menu Catalog & Branch QR Ordering:** Split cleanly into pure `Menu Catalog` (role-gated add/edit + image picker + live availability) and `Branch QR Menu` (loopback QR server, PNG/SVG download, GPS Haversine geofence verification, WhatsApp in-chat ordering).
- **Offline Micro-LLM & Voice:** Pure-Rust tiny transformer runtime (`bhojantra-micro-llm`) with Cafe Intent Engine fallback and offline `22050 Hz` PCM WAV voice callouts (`Speak` / `Announce`).
- **Kiosk Lockdown (14 Policies):** Pure-Rust macOS C-ABI, Win32 FFI, and Android `startLockTask` implementations alongside isolated `adapters/seb-lockdown/`.
- **WhatsApp / OpenWA Sidecar (Desktop Only):** Loopback-only (`127.0.0.1:2785` + webhook `:2790`), HMAC-SHA256 verification, clickable poll ordering, GPS location gate, rate limiting, and stdlib-only Python setup orchestrator (`adapters/openwa/`).
- **Android Biometric Attendance:** Pure-Java `MainActivity` + `MobileFaceNet-192` TFLite XNNPACK on-device enrollment & verification (`arm64-v8a` + `x86_64`).

---

## Role × Branch × Tool Matrix

| Role | Branch Scope | Desktop Apps | Settings Panes |
| :--- | :--- | :--- | :--- |
| **Founder / Owner** | Multi-branch | All apps (incl. Kiosk, Attendance, HR, Accounts, Services, WhatsApp) | All 16 panes |
| **Admin** | Multi-branch | All core apps | All 16 panes |
| **Manager** *(covers HR)* | Multi-branch | POS, Kitchen, Menu & QR, Bills, WhatsApp, Attendance, Services, Accounts (no Franchise), HR, Workspace, Settings | Personal + Operational (no Security, Kiosk, Backups) |
| **Accountant** | Multi-branch | Bills, Accounts (incl. Franchise), Workspace, Settings | Personal only (6 panes) |
| **Auditor** | **1-branch limit** | Bills, Accounts (no Franchise), Workspace, Settings | Personal only (6 panes) |
| **Biller** | **1-branch limit** | POS, Menu & QR (locked branch), Bills, Workspace, Settings | Personal only (6 panes) |
| **Order Taker** | **1-branch limit** | POS, Menu & QR (locked branch), Workspace, Settings | Personal only (6 panes) |
| **Chef** | **1-branch limit** | Kitchen, Workspace, Settings | Personal only (6 panes) |
| **Employee** | **1-branch limit** | Workspace (Staff Portal), Settings | Personal only (6 panes) |

---

## Repository Structure

```text
bhojantra/
├── Cargo.toml / Cargo.lock
├── THIRD_PARTY_NOTICES.md
├── PROJECT_HANDOFF.md
├── AGENTS.md                               # Mandatory language, parity, and single-branch rules
├── .github/workflows/release-windows.yml   # Native windows-2022 CI build (incl. OpenWA + Local AI + QHD wallpaper) & release upload
├── assets/
│   ├── branding/                           # Transparent BHOJANTRA logo & square emblem
│   ├── micro-llm/                          # Bundled MIT Local AI weights (stories260K.bin + tok512_stories.bin)
│   └── wallpaper_qhd/                      # 121-frame QHD intro + 4K hero wallpaper (59 MB)
├── docs/
│   ├── images/                             # README logo & emblem assets
│   └── screenshots/                        # Fresh captured app screenshots
├── crates/
│   ├── bhojantra-core/                     # Domain models, GST/paise math, RBAC, QR, XLSX, face vault, kiosk
│   ├── bhojantra-messaging/                # Desktop OpenWA REST client, webhook supervisor, BookingFsm, Python setup runner
│   ├── bhojantra-micro-llm/                # Pure-Rust tiny LLM + formant WAV TTS
│   ├── bhojantra-print/                    # ESC/POS, LAN/CUPS/Win32 winspool.drv, PDF 1.4 generator, print agent (:9199)
│   ├── bhojantra-server/                   # Local HTTP/1.1 API server + MariaDB/MySQL DDL
│   └── bhojantra-ui/                       # Shared egui Liquid Glass UI & macOS-style desktop shell
├── apps/
│   ├── macos/                              # eframe wgpu/Metal (com.bhojantra.macos)
│   ├── windows/                            # eframe wgpu/DX12 (BHOJANTRA.Windows)
│   └── android/                            # NativeActivity + Java + MobileFaceNet-192 TFLite
├── adapters/                               # Isolated third-party stacks & stdlib Python helpers (HTTP/IPC only)
└── scripts/
    ├── build_macos_dmg.sh                  # One-command macOS .app + .dmg packager
    ├── build_android_apks.sh               # One-command 4-flavor Android APK builder
    └── package_windows_openwa.ps1          # Windows x64 OpenWA sidecar staging helper
```

---

## Building Android APKs from Source

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export NDK_HOME="$ANDROID_HOME/ndk/26.1.10909125"
TOOLCHAIN="$NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin"

rustup target add aarch64-linux-android x86_64-linux-android

CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$TOOLCHAIN/aarch64-linux-android26-clang" \
CC_aarch64_linux_android="$TOOLCHAIN/aarch64-linux-android26-clang" \
AR_aarch64_linux_android="$TOOLCHAIN/llvm-ar" \
cargo build --release -p bhojantra-android --target aarch64-linux-android

CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$TOOLCHAIN/x86_64-linux-android26-clang" \
CC_x86_64_linux_android="$TOOLCHAIN/x86_64-linux-android26-clang" \
AR_x86_64_linux_android="$TOOLCHAIN/llvm-ar" \
cargo build --release -p bhojantra-android --target x86_64-linux-android

mkdir -p apps/android/app/src/main/jniLibs/arm64-v8a apps/android/app/src/main/jniLibs/x86_64
cp target/aarch64-linux-android/release/libbhojantra_android.so apps/android/app/src/main/jniLibs/arm64-v8a/
cp target/x86_64-linux-android/release/libbhojantra_android.so apps/android/app/src/main/jniLibs/x86_64/

cd apps/android
gradle --no-daemon assembleFounderDebug assembleStaffDebug assembleAttendanceDebug assembleKitchenDebug
```

---

## Environment Variables & Security

No master credentials, API keys, or personal phone numbers are hardcoded in this repository. Optional overrides:

| Variable | Purpose |
| :--- | :--- |
| `BHOJANTRA_MASTER_KEY` | Optional owner master key (constant-time check; disabled when unset) |
| `BHOJANTRA_MASTER_LOGIN_CODE` | Optional 6-digit master login code (disabled when unset) |
| `BHOJANTRA_DISABLE_OPENWA_AUTOSTART=1` | Launch desktop app without spawning the OpenWA sidecar |
| `BHOJANTRA_DISABLE_SYS_NOTIFY=1` | Disable OS notification banners |
| `BHOJANTRA_WALLPAPER=hero4k` | Start directly on the static 4K hero background |
| `MICRO_LLM_DATA_DIR` | Directory containing optional `.bin` checkpoint & tokenizer files |

---

## Branding & Attribution

<p align="left">
  <img src="docs/images/bhojantra-emblem.png" alt="BHOJANTRA Emblem" width="72" align="left" />
  <b>BHOJANTRA by Agrigence</b><br/>
  Support: <a href="mailto:info@agrigence.in">info@agrigence.in</a><br/>
  Open-source dependencies, adapter boundaries, and license notices are documented in <a href="THIRD_PARTY_NOTICES.md">THIRD_PARTY_NOTICES.md</a>.
</p>
<br clear="left"/>
