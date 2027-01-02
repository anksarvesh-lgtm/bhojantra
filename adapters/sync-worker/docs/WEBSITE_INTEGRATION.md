# Website Integration Guide (`website/bhojantra-order.js`)

1. Include Cloudflare Turnstile on your ordering page:
   ```html
   <script src="https://challenges.cloudflare.com/turnstile/v0/api.js" async defer></script>
   ```
2. Sign the customer in with **Firebase Google Sign-In** (anonymous orders are rejected with `401`/`403` by the server).
3. Load `bhojantra-order.js` and mount the Turnstile widget with `action: "order"`:
   ```js
   import { createBhojantraOrderClient } from "./bhojantra-order.js";

   const api = createBhojantraOrderClient({
     apiBaseUrl: "https://api.your-domain.com",
     turnstileSitekey: "YOUR_TURNSTILE_SITEKEY",
     getGoogleIdToken: () => auth.currentUser.getIdToken(),
   });
   api.renderTurnstile(document.getElementById("turnstile-box"));
   ```
4. Never compute authoritative prices in the browser. Send only `{ menu_id, qty }`, the verified 10-digit Indian mobile number, and optional GPS `{ lat, lng, accuracy_m }`. The Worker fetches live prices/availability from D1, checks the outlet's circle/polygon geofence, verifies Turnstile (`siteverify`), assigns `order_no` (`invoice_no` stays `NULL` until paid), and returns an unguessable `order_token`.
5. Use `api.getOrderStatus(order_token)` for status-only tracking (zero PII), or `api.getMyOrders()` / `api.getMyBill(order_id)` while signed in with Google for customer-only history and paid bills.
6. Remember: **CORS is browser UX only, never authentication.** Always keep `websiteOrigins` strictly limited to your HTTPS domains in production.
