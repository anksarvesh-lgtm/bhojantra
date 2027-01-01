# Mandatory Project Rules

These rules apply to all code, architecture decisions, modifications, and builds in this repository.

## 1. Allowed Languages & Separate Adapter/Service Folders
- Use **Java**, **Rust**, and/or **C++** for all core native application code.
- Do **not** write first-party core app code in JavaScript/TypeScript, Kotlin, Swift, Objective-C, PHP, Python, Go, C#, or Dart.
- Minimal OS-required build, manifest, and packaging metadata (`Cargo.toml`, `CMakeLists.txt`, Gradle config, `AndroidManifest.xml`, `Info.plist`, Windows `.rc`/`.manifest`, resource XML) is permitted where the native toolchain requires it.
- Isolated open-source adapters/services may live only under `adapters/` over documented HTTP/REST or IPC boundaries with original license files and attribution preserved intact.

## 2. Three Exact Native App Targets
1. **Android** (`restr.agrigence.in`)
2. **Windows** (`restr.agrigence.in`)
3. **macOS** (`restr.agrigence.in`)

Maintain feature and behavior parity across all three native targets (desktop OpenWA Messaging Gateway excluded on Android by design).

## 3. Strict Exact macOS ↔ Windows Parity (Mandatory)
- **Every single change made to the macOS app MUST be applied with exact parity to the Windows app in the same task and commit.**
- Applies to `apps/macos/` ↔ `apps/windows/` (window chrome, CLI flags, `--snapshot`, tray icon/menu/tooltips, HWND hide/restore, shutdown cleanup, embedded icon/manifest, kiosk lockdown), every `#[cfg(target_os = "macos")]` ↔ `#[cfg(target_os = "windows")]` branch in shared crates, all 84+ / 99 tools, OpenWA (same pinned commit, Node & Python versions, client, MIT license), Local AI (`micro-llm/`), icons, wallpapers, and branding.
- **Required verification before marking any desktop task done:**
  1. `cargo build --release -p bhojantra-macos`, `cargo check -p bhojantra-windows` (**0 warnings**), and `cargo check -p bhojantra-android --target aarch64-linux-android`.
  2. Run `.github/workflows/release-windows.yml` (`windows-2022` CI) whenever `apps/windows/`, Windows `cfg` branches, `setup.rs`, OpenWA/AI bundling, or release artifacts change.
  3. Explicitly report any OS-level divergence instead of silently shipping a stub.

## 4. Branding & Attribution
- Canonical product brand is **`BHOJANTRA`** (`crates/bhojantra-core/src/brand.rs`).
- Never hardcode secrets, master credentials, or personal phone numbers in source or git history; use environment overrides (`BHOJANTRA_MASTER_KEY`, `BHOJANTRA_MASTER_LOGIN_CODE`).
- Document every third-party dependency and license in `THIRD_PARTY_NOTICES.md`.

## 5. Single-Branch Repository Policy
- Push all code strictly to **`main`** — do **not** create or leave extra local or remote branches.
- Everything needed to clone and rebuild macOS, Windows, and Android (crates, apps, adapters, branding, `micro-llm/` weights, `wallpaper_qhd/` frames, CI workflow, and build scripts) must live on `main`.
