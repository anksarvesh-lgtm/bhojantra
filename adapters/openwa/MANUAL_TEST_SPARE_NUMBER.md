# Manual Test Guide — Spare WhatsApp Number (Baileys Engine)

> **Warning:** Unofficial WhatsApp Web clients (including Baileys) carry higher account-ban risk than the official WhatsApp Business Cloud API. Always use a **dedicated spare phone number** and keep `SEND_PACING_ENABLED=true` and client rate limits enabled.

## Prerequisites
- Built and launched **Campus wali coffee** (`BHOJANTRA`) macOS `.dmg` (or Windows installer).
- A spare phone with WhatsApp installed and a camera to scan the pairing QR code.
- A second recipient phone number (`+91XXXXXXXXXX`) you own.

## Checklist
1. **First launch (no Docker, Node, or Python installed):**
   - Open the app → navigate to **Communications** (`Comms`).
   - Confirm status transitions `STARTING...` → `READY · 127.0.0.1:2785` (within ~15–30s).
   - Verify `~/Library/Application Support/CampusWaliCoffee/openwa/secrets.env` exists with `0600` permissions and random 64-hex `API_MASTER_KEY`, `API_KEY_PEPPER`, and `OPENWA_WEBHOOK_SECRET`.
2. **System tray & window close:**
   - Close the app window (`Cmd+W` or red close button).
   - Confirm the menu-bar icon `CWC WA` stays visible and `curl -fsS http://127.0.0.1:2785/api/health/ready` still returns `200 OK`.
   - Click `CWC WA` → **Open WhatsApp Panel** to bring the window back.
3. **Auto-signed-in full dashboard:**
   - Click **Open Full Dashboard (Auto Sign-In)**.
   - Confirm the native `WKWebView` window opens directly into the OpenWA dashboard without asking you to paste an API key.
4. **Create & pair session (no dashboard required too):**
   - Either in the **Direct API Actions** bar click **Get QR JSON** (or open the dashboard → **Sessions** → create `cwc-main` → scan QR from your spare phone's *Linked Devices*).
   - Click **Session Status** and confirm status becomes `connected` / `READY`.
5. **Send text (Rust UI & bundled Python CLI):**
   - Enter your second test phone number (`+91...`) and click **Send Text**. Confirm delivery once (no duplicates).
   - Test via bundled Python 3.12 without installing anything:
     ```bash
     APP="/Applications/Campus wali coffee.app/Contents/Resources/openwa-bundle"
     "$APP/python/bin/python3" "$APP/python-client/openwa_client.py" status
     "$APP/python/bin/python3" "$APP/python-client/openwa_client.py" send-text "+91XXXXXXXXXX" "Test from Python 3.12"
     ```
6. **Send media:**
   - Select `image` in the **Direct API Actions** bar, paste a small HTTPS PNG URL, click **Send Media**, and confirm receipt on the recipient phone.
7. **Inbound webhook verification:**
   - Click **Register Webhook** in **Direct API Actions**.
   - Send `MENU` from the second phone to the spare WhatsApp number.
   - Confirm the verified event appears under **Verified Incoming Webhooks** in the panel (HMAC-verified and deduplicated by `idempotencyKey`).
8. **Clean shutdown:**
   - Click menu-bar `CWC WA` → **Quit (Stops OpenWA)**.
   - Confirm `lsof -i :2785` shows nothing listening and `ps aux | grep openwa` shows no leftover Node process.
9. **Updating OpenWA later:**
   - Pull/replace the read-only `OpenWA/` folder with the newer tagged release.
   - Re-run the staging build script (macOS `native/build/openwa-bundle/macos-arm64` or `native/scripts/package_windows_openwa.ps1` on Windows).
   - Rebuild the `.dmg` / Windows installer. User sessions and SQLite DBs in `<AppData>/openwa/data/` are preserved across upgrades (do **not** delete `secrets.env` or `API_KEY_PEPPER`).
