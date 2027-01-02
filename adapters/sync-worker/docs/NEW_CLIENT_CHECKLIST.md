# New Client Deployment Checklist

1. **Create isolated client accounts/projects (nothing shared between clients):**
   - Client's Cloudflare account (recommended: **Workers Paid `$5/mo`** for `30 s` CPU, `30d` D1 Time Travel, `1M` DO req/mo; enable payment method to activate R2 even within the 10 GB free allowance).
   - Client's **Firebase project** with Google Sign-In enabled + optional custom `authDomain` proxy.
   - Least-privilege Firebase **Service Account** JSON (Identity Toolkit Admin permissions only — no Firestore needed).
2. **Prepare local gitignored client folder:**
   ```bash
   cp -r clients/example clients/<slug>
   chmod 600 clients/<slug>/secrets.env
   ```
   - Fill `clients/<slug>/client.config.jsonc` (`env: "production"` requires `customDomain`, forbids `workers.dev` and `localhost`).
   - Fill `clients/<slug>/secrets.env` (`FIREBASE_SERVICE_ACCOUNT_JSON` **REQUIRED**, generate `R2_SIGNING_KEY` and `WS_TICKET_SIGNING_KEY` with `openssl rand -hex 32`).
   - Optionally fill `BREVO_API_KEY`, `BREVO_REPLY_TO_EMAIL`, `BREVO_ORDER_TEMPLATE_ID` for automatic **paid + delivered** PDF bill emails.
3. **Verify configuration without changing anything:**
   ```bash
   cargo run -p bhojantra-sync-cli -- setup <slug> --plan
   ```
4. **Provision & deploy (only after explicit approval):**
   ```bash
   cargo run -p bhojantra-sync-cli -- setup <slug> --apply
   ```
   - Safe to re-run (idempotent). Auto-creates D1, private R2, managed Turnstile widget, runs migrations, deploys Worker, uploads secrets via stdin.
5. **Post-deploy verification:**
   - Check `GET https://<customDomain>/health` and `GET https://<customDomain>/ready` (`ok: true`).
   - Verify unauthenticated `GET /v1/sync` returns `401`.
   - Verify wrong `Origin` receives no `Access-Control-Allow-Origin` header.
   - Configure the outlet's circle/polygon geofence before accepting public website orders.
   - Mint initial outlet/table 256-bit QR tokens (`POST /v1/qr-tokens`) and save the one-time raw links cleanly.
6. **Operations:**
   - **Rollback Worker code:** `cargo run -p bhojantra-sync-cli -- rollback <slug>` *(remember: D1/R2 data are NOT rolled back).*
   - **Full owner export:** `cargo run -p bhojantra-sync-cli -- export <slug>` *(writes SQL dump into gitignored `exports/`).*
