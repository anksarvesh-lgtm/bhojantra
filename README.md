# BHOJANTRA — Unified Native Hospitality Suite

Strictly built with **Rust** and **Java** only (zero JS/TS, Kotlin, Swift, Objective-C, Python, PHP, C#, or Dart), targeting feature and visual parity across **Android**, **Windows**, and **macOS**.

## Architecture

- `crates/bhojantra-core/` — Shared pure-Rust domain models, single-source brand constants (`brand.rs`), exact `i64` paise / `i128` half-up GST & 10-step pricing (`ledger_math.rs`), RFC 9562 UUIDv7, 3-state CAS `409` order lifecycle, unified RBAC (`rbac.rs`), per-outlet 34-option `OutletCapabilities`, ISO/IEC 18004 EC-Level H QR + SHA-256 token + IP rate limiter (`qr.rs`), pure-Rust `.xlsx`/`.csv` import/export (`xlsx_io.rs`), kitchen/floor/bar/allergen-DAG/rooms/OTP engines (`ops_phase3.rs`), clean-room ERP (`erp_phase4.rs`) & HRMS (`hrms_phase4.rs`), offline sync queue + `TMP-*` reconciliation + aggregator HMAC DLQ (`sync_phase5.rs`), and revenue AI/BCG/combos/auto-86/voice-intent/IRP/DPDP engines (`revenue_phase7.rs`).
- `crates/bhojantra-print/` — Native thermal ESC/POS (with `GS v 0` raster & `DUPLICATE` stamp), LAN TCP (`9100`) & CUPS OS spooler (`lp -o raw`) transports, pure-Rust PDF-1.4 invoice renderer (`/Times-Roman`/`/Times-Bold` default, optional runtime TTF Devanagari/`₹` shaping via `harfrust`, `0.055` diagonal watermark, `PAID`/`VOID`/`DUPLICATE` stamps), and the 7-route loopback daemon `bhojantra-print-agent` (`127.0.0.1:9199`).
- `crates/bhojantra-messaging/` — **Desktop-only** Messaging Gateway adapter (Windows & macOS only; **completely excluded on Android**). Includes loopback-only `HttpLoopbackProvider` (`127.0.0.1:2785`), raw-body `HMAC-SHA256` verification, conversational booking FSM, base64 PDF GST bills, send-pacing/warmup ramp, alerts/nightly P&L summary, and human handoff inbox.
- `crates/bhojantra-ui/` — Shared layered Liquid Glass Design System (`liquid_glass.rs`, `theme.rs`, `widgets.rs`, `layout.rs`), atmospheric 4-glow espresso/cream mesh (`#120404` / `#F7EFE7`), runtime OS **Times New Roman** (`Noto Serif` on Android), 3-step onboarding wizard, and unified hospitality screens.
- `crates/bhojantra-server/` — Clean-room multi-threaded Rust HTTP/1.1 API server (`BHOJANTRA_*` env config) with dedicated secret enforcement, 7-method auth & server-side logout revocation, 17 backend module descriptors, retry outbox, signed/redacted backup manifests, Phases 3–7 routes, and 31-table MariaDB/MySQL DDL (`migrations/001_initial_bhojantra_schema.sql`).
- `apps/macos/` — Native macOS app (`wgpu` Metal backend, `com.bhojantra.macos`, `BHOJANTRA.icns`, `Info.plist`).
- `apps/windows/` — Native Windows app (`wgpu` DX12/Vulkan backend, `BHOJANTRA.Windows`, `bhojantra.ico`, `AppxManifest.xml`, `app.manifest`, `app.rc`).
- `apps/android/` — Native Android Gradle project (`com.bhojantra.app`) with pure-Java `MainActivity.java` loading `libbhojantra_android.so` (`glow` GLES backend). Desktop Messaging Gateway is excluded.

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for open-source dependency notices.

## Build, Test & Package

```bash
# Full workspace unit tests (58 tests: 36 core, 6 print, 3 messaging, 13 server)
cargo test -p bhojantra-print -p bhojantra-core -p bhojantra-messaging -p bhojantra-server

# Release server & local print-agent daemons
cargo build --release -p bhojantra-server
cargo build --release -p bhojantra-print --bin bhojantra-print-agent

# macOS native app (release)
cargo build --release -p bhojantra-macos

# Windows check (full .exe / MSIX packaging requires a Windows host)
cargo check -p bhojantra-windows

# Android native libraries (arm64-v8a & x86_64)
NDK="$HOME/Library/Android/sdk/ndk/26.1.10909125/toolchains/llvm/prebuilt/darwin-x86_64/bin"
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK/aarch64-linux-android26-clang" \
CC_aarch64_linux_android="$NDK/aarch64-linux-android26-clang" \
AR_aarch64_linux_android="$NDK/llvm-ar" \
cargo build -p bhojantra-android --target aarch64-linux-android --release
```

Launch flags for `bhojantra-macos`: `--theme dark|light`, `--view dashboard|pos|kds|orders|cash|tables|catalog|inventory|ops|finance|franchise|hr|comms|reports|staff|settings|auth|lock`, `--onboarding`, `--onboarding-step 0|1|2`, `--pin-modal`, `--size WxH`, `--snapshot <file.png>`.

## Production Deployment Notes

When deploying outside offline local development, wire the documented online adapters:
- `axum`/`sqlx` MariaDB pool executing `crates/bhojantra-server/migrations/001_initial_bhojantra_schema.sql`
- AES-256-GCM AEAD encryption alongside HMAC-SHA256 backup manifest signing
- RS256 JWKS verification for federated Google sign-in and SMTP/Brevo mail sender for the retry outbox
- `rusqlite` local cache adapter behind `OfflineSyncQueue` (replaces atomic JSON journal when packaged)
- Win32 `WritePrinter` spooler and direct USB/Bluetooth serial drivers
