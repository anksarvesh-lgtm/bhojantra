/**
 * BHOJANTRA Website Ordering Snippet (ONLY hand-authored JS file).
 * Required by browsers for Google Sign-In ID token, Turnstile single-use token reset,
 * authenticated ordering, and status-only order tracking.
 *
 * Usage:
 *   const client = createBhojantraOrderClient({
 *     apiBaseUrl: "https://api.example.com",
 *     turnstileSitekey: "0x4AAAAAAA...",
 *     getGoogleIdToken: () => firebase.auth().currentUser.getIdToken(false),
 *   });
 */
export function createBhojantraOrderClient({ apiBaseUrl, turnstileSitekey, getGoogleIdToken }) {
  const base = apiBaseUrl.replace(/\/+$/, "");
  let widgetId = null;

  function renderTurnstile(container) {
    if (!window.turnstile || !container) return null;
    widgetId = window.turnstile.render(container, {
      sitekey: turnstileSitekey,
      action: "order",
    });
    return widgetId;
  }

  function resetTurnstile() {
    if (window.turnstile && widgetId !== null) {
      window.turnstile.reset(widgetId);
    }
  }

  async function fetchMenu({ outletId, qrToken }) {
    const url = qrToken
      ? `${base}/v1/public/qr/${encodeURIComponent(qrToken)}/menu`
      : `${base}/v1/public/${encodeURIComponent(outletId)}/menu`;
    const res = await fetch(url);
    if (!res.ok) throw new Error(`Menu load failed (${res.status})`);
    return res.json();
  }

  async function placeOrder({ outletId, qrToken, items, mobile, customerName, orderType, deliveryAddress, note, location }) {
    const idToken = await getGoogleIdToken();
    if (!idToken) throw new Error("Google sign-in is required before placing an order.");
    const turnstileToken = widgetId !== null && window.turnstile
      ? window.turnstile.getResponse(widgetId)
      : "";
    if (!turnstileToken) throw new Error("Please complete the verification check.");

    const url = qrToken
      ? `${base}/v1/public/qr/${encodeURIComponent(qrToken)}/orders`
      : `${base}/v1/public/${encodeURIComponent(outletId)}/orders`;
    const idemKey = crypto.randomUUID();
    try {
      const res = await fetch(url, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${idToken}`,
          "Idempotency-Key": idemKey,
        },
        body: JSON.stringify({
          items: items.map(({ menu_id, qty }) => ({ menu_id, qty })), // never sends price/total
          mobile,
          customer_name: customerName || "",
          order_type: orderType || "takeaway",
          delivery_address: deliveryAddress || null,
          note: note || "",
          turnstile_token: turnstileToken,
          lat: location?.lat ?? null,
          lng: location?.lng ?? null,
          accuracy_m: location?.accuracy_m ?? null,
        }),
      });
      const data = await res.json();
      if (!res.ok) throw new Error(data?.error || `Order failed (${res.status})`);
      return data;
    } finally {
      // Turnstile tokens are single-use: always reset before retry.
      resetTurnstile();
    }
  }

  async function getOrderStatus(orderToken) {
    const res = await fetch(`${base}/v1/public/orders/${encodeURIComponent(orderToken)}`);
    if (!res.ok) throw new Error(`Status check failed (${res.status})`);
    return res.json();
  }

  async function getMyOrders() {
    const idToken = await getGoogleIdToken();
    const res = await fetch(`${base}/v1/customer/orders`, {
      headers: { Authorization: `Bearer ${idToken}` },
    });
    if (!res.ok) throw new Error(`History failed (${res.status})`);
    return res.json();
  }

  async function getMyBill(orderId) {
    const idToken = await getGoogleIdToken();
    const res = await fetch(`${base}/v1/customer/bills/${encodeURIComponent(orderId)}`, {
      headers: { Authorization: `Bearer ${idToken}` },
    });
    if (!res.ok) throw new Error(`Bill not available (${res.status})`);
    return res.json();
  }

  return { renderTurnstile, resetTurnstile, fetchMenu, placeOrder, getOrderStatus, getMyOrders, getMyBill };
}
