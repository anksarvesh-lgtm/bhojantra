# Code Signing & OS Trust Guide (`restr.agrigence.in`)

This guide covers the **only legitimate, security-compliant ways** to eliminate macOS Gatekeeper and Windows SmartScreen / Defender warnings. Never use UPX packers, obfuscators, or Gatekeeper/SmartScreen bypass tricks — those increase antivirus flags and violate OS security.

## Package Identifier
- Canonical ID across macOS, Windows, and Android: **`restr.agrigence.in`**
  - Android flavors: `restr.agrigence.in.founder`, `restr.agrigence.in.staff`, `restr.agrigence.in.attendance`, `restr.agrigence.in.kitchen`
  - *(Note: Standard App Store / Play Store reverse-DNS convention would be `in.agrigence.restr` if you later publish to stores.)*

## What Is Already Applied in This Repo
- **macOS:**
  - Full `Info.plist` metadata (`CFBundleIdentifier`, version, copyright, camera/mic/local-network usage descriptions).
  - Minimal Hardened Runtime entitlements in `apps/macos/entitlements.plist` (`allow-jit` for Node.js V8, `disable-library-validation` for `better-sqlite3`, network & optional camera/mic).
  - `scripts/build_macos_dmg.sh` automatically runs **Developer ID signing + Hardened Runtime + `notarytool` + `stapler`**, and emits `SHA256SUMS-macos.txt`.
- **Windows:**
  - Full `VERSIONINFO`, `app.manifest`, `AppxManifest.xml`, and `installer.iss` metadata (`Agrigence`, `info@agrigence.in`, `https://restr.agrigence.in`).
  - Standard Inno Setup `lzma2` compression (no UPX or obfuscation).
  - `.github/workflows/release-windows.yml` automatically runs **Authenticode SHA-256 signing + DigiCert RFC 3161 timestamping** when secrets are configured, and emits `SHA256SUMS-windows.txt`.

## Zero Warnings on macOS (Gatekeeper)
Without Apple notarization, macOS always shows *"cannot be verified / unidentified developer"* on downloaded apps.
1. Enroll in the **Apple Developer Program** (\$99/yr) and create a **Developer ID Application** certificate.
2. Save notarytool credentials locally (or export `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`):
   ```bash
   xcrun notarytool store-credentials bhojantra-notary \
     --apple-id "you@agrigence.in" --team-id "TEAMID" --password "app-specific-password"
   ```
3. Build, sign, notarize, and staple:
   ```bash
   MACOS_CODESIGN_IDENTITY="Developer ID Application: Agrigence (TEAMID)" \
   NOTARY_KEYCHAIN_PROFILE="bhojantra-notary" \
   ./scripts/build_macos_dmg.sh
   ```

## Reducing / Removing Warnings on Windows (SmartScreen & Defender)
1. **Recommended for India-based developers:** Publish via **Microsoft Store (MSIX)** — Microsoft signs your package for free and grants immediate SmartScreen trust. *(Note: Azure Artifact/Trusted Signing public-trust profiles for individual developers are restricted to the US & Canada.)*
2. **Direct `.exe` distribution:** Purchase an **OV Code Signing Certificate** from a CA supporting India (DigiCert, Sectigo, SSL.com, GlobalSign). Export as `.pfx` and add two GitHub Actions repository secrets:
   - `WIN_CERT_PFX_BASE64` — Base64-encoded `.pfx`
   - `WIN_CERT_PASSWORD` — `.pfx` password
   `.github/workflows/release-windows.yml` signs automatically and timestamps with `http://timestamp.digicert.com`. *(Signed builds still build SmartScreen reputation over initial downloads.)*
3. **If Microsoft Defender flags a clean build (false positive):** Submit the file to the official Microsoft Security Intelligence portal: https://www.microsoft.com/en-us/wdsi/filesubmission
