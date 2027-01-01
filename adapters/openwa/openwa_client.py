"""Stdlib-only Python client and loopback webhook receiver for OpenWA v0.43.0.

Zero third-party pip packages required (runs on bundled standalone Python 3.12
or any Python 3.9+). Endpoints and JSON payload fields match OpenWA/openapi.json
without modifying OpenWA source code.

Reads port and API key from the app's data folder (`secrets.env` + optional
`runtime.json` active_port override); never hardcodes credentials or ports.
"""

from __future__ import annotations

import collections
import dataclasses
import hashlib
import hmac
import http.client
import http.server
import json
import os
import pathlib
import re
import socket
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable, Deque, Dict, List, Optional, Sequence, Set, Tuple

OPENWA_SIGNATURE_HEADER = "X-OpenWA-Signature"
_LOOPBACK_HOSTS = ("127.0.0.1", "localhost")
_TRANSIENT_HTTP = frozenset((502, 503, 504))
_SAFE_METHODS = frozenset(("GET", "HEAD", "DELETE"))


class OpenWaError(RuntimeError):
    """Base error with machine-readable code."""

    def __init__(self, code: str, message: str, status_code: Optional[int] = None) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message
        self.status_code = status_code


class OpenWaRateLimitError(OpenWaError):
    """Raised when local pacing or server HTTP 429 blocks a send."""

    def __init__(self, message: str, retry_after_seconds: float = 1.0) -> None:
        super().__init__("OPENWA_RATE_LIMITED", message, status_code=429)
        self.retry_after_seconds = retry_after_seconds


class OpenWaAuthError(OpenWaError):
    """Raised on HTTP 401/403."""


def default_openwa_data_dir() -> pathlib.Path:
    override = os.environ.get("BHOJANTRA_OPENWA_DATA_DIR", "").strip()
    if override:
        return pathlib.Path(override)
    if sys.platform == "darwin":
        return pathlib.Path.home() / "Library" / "Application Support" / "CampusWaliCoffee" / "openwa"
    if os.name == "nt":
        base = os.environ.get("APPDATA") or os.environ.get("LOCALAPPDATA") or str(pathlib.Path.home())
        return pathlib.Path(base) / "CampusWaliCoffee" / "openwa"
    xdg = os.environ.get("XDG_DATA_HOME", "").strip()
    base_dir = pathlib.Path(xdg) if xdg else pathlib.Path.home() / ".local" / "share"
    return base_dir / "campus-wali-coffee" / "openwa"


def format_whatsapp_chat_id(raw: str) -> str:
    t = (raw or "").strip()
    if not t or len(t) > 80 or any(ord(ch) < 32 for ch in t):
        raise OpenWaError("INVALID_CHAT_ID", "Recipient chatId/phone is invalid")
    if t.endswith(("@c.us", "@g.us", "@lid")):
        local = t.split("@", 1)[0]
        if not local:
            raise OpenWaError("INVALID_CHAT_ID", "JID local part is empty")
        return t
    digits = re.sub(r"\D+", "", t)
    if not (8 <= len(digits) <= 15):
        raise OpenWaError("INVALID_PHONE_NUMBER", "Phone number must have 8-15 digits")
    return f"{digits}@c.us"


def validate_session_name(raw: str) -> str:
    s = (raw or "").strip()
    if not (3 <= len(s) <= 50) or not re.fullmatch(r"[A-Za-z0-9-]+", s):
        raise OpenWaError("INVALID_OPENWA_SESSION_NAME", "Session name must be 3-50 ASCII letters, digits, or '-'")
    return s


def verify_openwa_signature(secret: str, raw_body: bytes, sig_header: str) -> bool:
    """Constant-time verification of `X-OpenWA-Signature: sha256=<hex>` over raw body bytes."""
    if not secret or len(secret) < 16:
        return False
    hdr = (sig_header or "").strip()
    if hdr.lower().startswith("sha256="):
        provided = hdr[7:].strip().lower()
    else:
        return False
    expected = hmac.new(secret.encode("utf-8"), raw_body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, provided)


def parse_openwa_webhook(raw_body: bytes) -> Dict[str, Any]:
    """Parses OpenWA's verified JSON webhook envelope (`event`, `sessionId`, `idempotencyKey`, `data`)."""
    try:
        payload = json.loads(raw_body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise OpenWaError("INVALID_JSON", f"Malformed webhook JSON: {exc}") from exc
    if not isinstance(payload, dict):
        raise OpenWaError("INVALID_WEBHOOK", "Webhook payload must be a JSON object")
    event = str(payload.get("event") or "").strip()
    if not event:
        raise OpenWaError("MISSING_OPENWA_EVENT", "Webhook payload missing 'event'")
    data = payload.get("data") if isinstance(payload.get("data"), dict) else {}
    sender = data.get("from") or data.get("chatId") or data.get("author")
    text = data.get("body") if data.get("body") is not None else (data.get("text") if data.get("text") is not None else data.get("caption"))
    idem = str(payload.get("idempotencyKey") or "").strip() or None
    return {
        "event": event,
        "session_id": str(payload.get("sessionId") or ""),
        "idempotency_key": idem,
        "delivery_id": payload.get("deliveryId"),
        "timestamp": payload.get("timestamp"),
        "sender": str(sender).strip() if sender else None,
        "text": str(text).strip() if text is not None else None,
        "from_me": bool(data.get("fromMe", False)),
        "is_group": bool(sender and str(sender).endswith("@g.us")),
        "raw_data": data,
    }


@dataclasses.dataclass(frozen=True)
class OpenWaRuntimeConfig:
    data_dir: pathlib.Path
    port: int
    base_url: str
    session_id: str
    api_key: str
    webhook_secret: str

    @classmethod
    def load_from_data_dir(cls, data_dir: Optional[pathlib.Path] = None) -> "OpenWaRuntimeConfig":
        target_dir = pathlib.Path(data_dir) if data_dir is not None else default_openwa_data_dir()
        secrets_path = target_dir / "secrets.env"
        if not secrets_path.is_file():
            raise OpenWaError("OPENWA_CONFIG_MISSING", f"Missing {secrets_path}")
        vals: Dict[str, str] = {}
        for raw_line in secrets_path.read_text(encoding="utf-8").splitlines():
            line = raw_line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, v = line.split("=", 1)
            vals[k.strip()] = v.strip().strip('"').strip("'")

        port = int(vals.get("OPENWA_PORT", "0") or "0")
        runtime_path = target_dir / "runtime.json"
        if runtime_path.is_file():
            try:
                rt = json.loads(runtime_path.read_text(encoding="utf-8"))
                active_port = int(rt.get("active_port") or 0)
                if 1 <= active_port <= 65535:
                    port = active_port
            except (ValueError, TypeError, json.JSONDecodeError):
                pass

        api_key = vals.get("API_MASTER_KEY", "")
        if len(api_key) < 16:
            raise OpenWaError("OPENWA_API_KEY_MISSING", "API_MASTER_KEY missing or too short in secrets.env")
        if port <= 0 or port > 65535:
            raise OpenWaError("OPENWA_PORT_MISSING", "OPENWA_PORT missing in secrets.env / runtime.json")
        return cls(
            data_dir=target_dir,
            port=port,
            base_url=f"http://127.0.0.1:{port}",
            session_id=vals.get("OPENWA_SESSION_ID") or "cwc-main",
            api_key=api_key,
            webhook_secret=vals.get("OPENWA_WEBHOOK_SECRET", ""),
        )


@dataclasses.dataclass(frozen=True)
class RetryPolicy:
    max_attempts: int = 3
    base_backoff_s: float = 0.25
    max_backoff_s: float = 2.0


class ClientRateLimiter:
    """Thread-safe minimum-gap and rolling hourly cap for outbound sends."""

    def __init__(self, min_gap_s: float = 1.2, max_per_hour: int = 120) -> None:
        self.min_gap_s = max(0.0, float(min_gap_s))
        self.max_per_hour = max(0, int(max_per_hour))
        self._lock = threading.Lock()
        self._last_send: Optional[float] = None
        self._recent_hour: Deque[float] = collections.deque()

    def check_and_record(self) -> None:
        if self.min_gap_s == 0.0 and self.max_per_hour == 0:
            return
        now = time.monotonic()
        with self._lock:
            while self._recent_hour and now - self._recent_hour[0] >= 3600.0:
                self._recent_hour.popleft()
            if self.min_gap_s > 0.0 and self._last_send is not None:
                elapsed = now - self._last_send
                if elapsed < self.min_gap_s:
                    wait_s = self.min_gap_s - elapsed
                    raise OpenWaRateLimitError(
                        f"Local rate limit active; wait {wait_s:.2f}s before next send",
                        retry_after_seconds=wait_s,
                    )
            if self.max_per_hour > 0 and len(self._recent_hour) >= self.max_per_hour:
                raise OpenWaRateLimitError(
                    f"Local hourly cap ({self.max_per_hour}/hr) reached",
                    retry_after_seconds=60.0,
                )
            self._last_send = now
            self._recent_hour.append(now)


class WebhookDeduplicator:
    """Bounded in-memory deduplicator keyed on verified delivery `idempotencyKey`."""

    def __init__(self, max_keys: int = 2048) -> None:
        self._max_keys = max(16, int(max_keys))
        self._seen: Set[str] = set()
        self._order: Deque[str] = collections.deque()
        self._lock = threading.Lock()

    def check_and_insert(self, key: Optional[str]) -> bool:
        if not key or not key.strip():
            return True
        k = key.strip()
        with self._lock:
            if k in self._seen:
                return False
            if len(self._order) >= self._max_keys:
                old = self._order.popleft()
                self._seen.discard(old)
            self._seen.add(k)
            self._order.append(k)
            return True


def _validate_loopback_base_url(base_url: str) -> str:
    cleaned = (base_url or "").strip().rstrip("/")
    parsed = urllib.parse.urlparse(cleaned)
    if parsed.scheme != "http" or parsed.hostname not in _LOOPBACK_HOSTS or not parsed.port:
        raise OpenWaError("SIDECAR_MUST_BE_LOOPBACK_ONLY", f"Refusing non-loopback OpenWA URL: {cleaned}")
    return f"http://127.0.0.1:{parsed.port}"


class OpenWaClient:
    """Loopback HTTP client for OpenWA v0.43.0 REST endpoints."""

    def __init__(
        self,
        base_url: str,
        session_id: str,
        api_key: str,
        *,
        timeout_s: float = 10.0,
        retry_policy: Optional[RetryPolicy] = None,
        rate_limiter: Optional[ClientRateLimiter] = None,
    ) -> None:
        self.base_url = _validate_loopback_base_url(base_url)
        sid = (session_id or "").strip()
        if not sid or len(sid) > 64 or "/" in sid or any(ord(c) < 32 for c in sid):
            raise OpenWaError("INVALID_OPENWA_SESSION_ID", "Invalid session ID")
        if not (api_key or "").strip():
            raise OpenWaError("OPENWA_API_KEY_REQUIRED", "API key must not be empty")
        self.session_id = sid
        self.api_key = api_key.strip()
        self.timeout_s = max(0.2, min(60.0, float(timeout_s)))
        self.retry_policy = retry_policy or RetryPolicy()
        self.rate_limiter = rate_limiter if rate_limiter is not None else ClientRateLimiter(1.2, 120)

    @classmethod
    def from_data_dir(
        cls,
        data_dir: Optional[pathlib.Path] = None,
        *,
        timeout_s: float = 10.0,
        retry_policy: Optional[RetryPolicy] = None,
        rate_limiter: Optional[ClientRateLimiter] = None,
    ) -> "OpenWaClient":
        cfg = OpenWaRuntimeConfig.load_from_data_dir(data_dir)
        return cls(
            cfg.base_url,
            cfg.session_id,
            cfg.api_key,
            timeout_s=timeout_s,
            retry_policy=retry_policy,
            rate_limiter=rate_limiter,
        )

    def _session_seg(self) -> str:
        return urllib.parse.quote(self.session_id, safe="-_.")

    @staticmethod
    def _extract_message_id(data: Any) -> str:
        if isinstance(data, dict):
            for key in ("id", "messageId", "message_id"):
                if isinstance(data.get(key), str) and data[key]:
                    return data[key]
            nested = data.get("data")
            if isinstance(nested, dict) and isinstance(nested.get("id"), str) and nested["id"]:
                return nested["id"]
        return "openwa-ok"

    def _request(
        self,
        method: str,
        path: str,
        body: Optional[Dict[str, Any]] = None,
        *,
        idempotency_key: Optional[str] = None,
        include_api_key: bool = True,
        is_send: bool = False,
    ) -> Tuple[int, Dict[str, str], Any]:
        if is_send:
            self.rate_limiter.check_and_record()
        clean_idem = (idempotency_key or "").strip() or None
        retry_allowed = method in _SAFE_METHODS or clean_idem is not None
        max_attempts = max(1, min(5, self.retry_policy.max_attempts)) if retry_allowed else 1

        headers: Dict[str, str] = {"Accept": "application/json", "Connection": "close"}
        if include_api_key:
            headers["X-API-Key"] = self.api_key
        if clean_idem:
            headers["Idempotency-Key"] = "".join(ch for ch in clean_idem if ord(ch) >= 32)[:128]
        raw_payload: Optional[bytes] = None
        if body is not None:
            raw_payload = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = "application/json"

        url = f"{self.base_url}{path}"
        attempt = 0
        while True:
            attempt += 1
            req = urllib.request.Request(url, data=raw_payload, headers=headers, method=method)
            try:
                with urllib.request.urlopen(req, timeout=self.timeout_s) as resp:
                    status = resp.status
                    resp_headers = {k.lower(): v for k, v in resp.headers.items()}
                    raw = resp.read().decode("utf-8", errors="replace")
                    parsed: Any = json.loads(raw) if raw.strip() else {}
                    return status, resp_headers, parsed
            except urllib.error.HTTPError as exc:
                status = exc.code
                resp_headers = {k.lower(): v for k, v in exc.headers.items()} if exc.headers else {}
                raw = exc.read().decode("utf-8", errors="replace") if exc.fp else ""
                try:
                    parsed = json.loads(raw) if raw.strip() else {}
                except json.JSONDecodeError:
                    parsed = {"raw": raw}
                if status == 429:
                    ra_val = parsed.get("retryAfterSeconds") or parsed.get("retry_after_seconds") or resp_headers.get("retry-after") or 10
                    try:
                        ra_s = float(ra_val)
                    except (ValueError, TypeError):
                        ra_s = 10.0
                    raise OpenWaRateLimitError(f"Server rate limited (retry after {ra_s:.0f}s)", retry_after_seconds=ra_s) from exc
                if status in (401, 403):
                    raise OpenWaAuthError("OPENWA_AUTH_ERROR", f"HTTP {status}: {raw}", status_code=status) from exc
                if status in _TRANSIENT_HTTP and attempt < max_attempts:
                    delay = min(self.retry_policy.max_backoff_s, self.retry_policy.base_backoff_s * (2 ** (attempt - 1)))
                    time.sleep(delay)
                    continue
                raise OpenWaError(f"OPENWA_HTTP_{status}", raw or exc.reason, status_code=status) from exc
            except (urllib.error.URLError, TimeoutError, socket.timeout, ConnectionError, http.client.HTTPException) as exc:
                if attempt < max_attempts:
                    delay = min(self.retry_policy.max_backoff_s, self.retry_policy.base_backoff_s * (2 ** (attempt - 1)))
                    time.sleep(delay)
                    continue
                if not retry_allowed and self.retry_policy.max_attempts > 1:
                    raise OpenWaError(
                        "OPENWA_DUPLICATE_RETRY_BLOCKED",
                        f"{exc} (pass idempotency_key to allow safe retry)",
                    ) from exc
                raise OpenWaError("OPENWA_CONNECT_FAILED", str(exc)) from exc

    # ── Health & Auth ────────────────────────────────────────────────────────

    def health_ready(self) -> Dict[str, Any]:
        _, _, data = self._request("GET", "/api/health/ready", include_api_key=False)
        return data if isinstance(data, dict) else {"raw": data}

    # ── Sessions & QR ────────────────────────────────────────────────────────

    def list_sessions(self) -> Any:
        _, _, data = self._request("GET", "/api/sessions")
        return data

    def create_session(self, name: str) -> Dict[str, Any]:
        valid = validate_session_name(name)
        _, _, data = self._request("POST", "/api/sessions", {"name": valid})
        return data

    def resolve_session_id(self, name_or_id: str) -> Optional[str]:
        """Resolves a session UUID from its human name (OpenWA session routes require `id`, not `name`)."""
        target = (name_or_id or "").strip()
        listing = self.list_sessions()
        items = listing if isinstance(listing, list) else (listing.get("data") if isinstance(listing, dict) else None)
        if isinstance(items, list):
            for entry in items:
                if isinstance(entry, dict) and (entry.get("id") == target or entry.get("name") == target):
                    sid = entry.get("id")
                    if isinstance(sid, str) and sid:
                        return sid
        return None

    def get_session_status(self) -> Dict[str, Any]:
        _, _, data = self._request("GET", f"/api/sessions/{self._session_seg()}")
        return data

    def start_session(self) -> Dict[str, Any]:
        _, _, data = self._request("POST", f"/api/sessions/{self._session_seg()}/start", {})
        return data

    def stop_session(self) -> Dict[str, Any]:
        _, _, data = self._request("POST", f"/api/sessions/{self._session_seg()}/stop", {})
        return data

    def get_session_qr(self) -> Dict[str, Any]:
        _, _, data = self._request("GET", f"/api/sessions/{self._session_seg()}/qr")
        return data

    # ── Outbound Messages (SendTextMessageDto / SendMediaMessageDto / SendAudioMessageDto) ──

    def send_text(
        self,
        recipient: str,
        text: str,
        *,
        idempotency_key: Optional[str] = None,
        quoted_message_id: Optional[str] = None,
        link_preview: Optional[bool] = None,
    ) -> str:
        chat_id = format_whatsapp_chat_id(recipient)
        payload: Dict[str, Any] = {"chatId": chat_id, "text": text}
        if quoted_message_id:
            payload["quotedMessageId"] = quoted_message_id
        if link_preview is not None:
            payload["linkPreview"] = bool(link_preview)
        _, _, data = self._request(
            "POST",
            f"/api/sessions/{self._session_seg()}/messages/send-text",
            payload,
            idempotency_key=idempotency_key,
            is_send=True,
        )
        return self._extract_message_id(data)

    @staticmethod
    def _build_media_payload(
        recipient: str,
        *,
        url: Optional[str] = None,
        base64_data: Optional[str] = None,
        mimetype: Optional[str] = None,
        filename: Optional[str] = None,
        caption: Optional[str] = None,
        quoted_message_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        chat_id = format_whatsapp_chat_id(recipient)
        payload: Dict[str, Any] = {"chatId": chat_id}
        if url:
            u = url.strip()
            if not u.startswith(("http://", "https://")):
                raise OpenWaError("INVALID_MEDIA_URL", "Media url must be http(s)")
            payload["url"] = u
        elif base64_data and mimetype:
            payload["base64"] = base64_data
            payload["mimetype"] = mimetype.strip()
            if filename:
                payload["filename"] = filename[:255]
        else:
            raise OpenWaError("INVALID_MEDIA_SOURCE", "Provide either url or base64_data + mimetype")
        if caption:
            payload["caption"] = caption[:1024]
        if quoted_message_id:
            payload["quotedMessageId"] = quoted_message_id
        return payload

    def send_image(
        self,
        recipient: str,
        *,
        url: Optional[str] = None,
        base64_data: Optional[str] = None,
        mimetype: Optional[str] = None,
        filename: Optional[str] = None,
        caption: Optional[str] = None,
        idempotency_key: Optional[str] = None,
    ) -> str:
        payload = self._build_media_payload(
            recipient, url=url, base64_data=base64_data, mimetype=mimetype, filename=filename, caption=caption
        )
        _, _, data = self._request(
            "POST",
            f"/api/sessions/{self._session_seg()}/messages/send-image",
            payload,
            idempotency_key=idempotency_key,
            is_send=True,
        )
        return self._extract_message_id(data)

    def send_video(
        self,
        recipient: str,
        *,
        url: Optional[str] = None,
        base64_data: Optional[str] = None,
        mimetype: Optional[str] = None,
        filename: Optional[str] = None,
        caption: Optional[str] = None,
        idempotency_key: Optional[str] = None,
    ) -> str:
        payload = self._build_media_payload(
            recipient, url=url, base64_data=base64_data, mimetype=mimetype, filename=filename, caption=caption
        )
        _, _, data = self._request(
            "POST",
            f"/api/sessions/{self._session_seg()}/messages/send-video",
            payload,
            idempotency_key=idempotency_key,
            is_send=True,
        )
        return self._extract_message_id(data)

    def send_audio(
        self,
        recipient: str,
        *,
        url: Optional[str] = None,
        base64_data: Optional[str] = None,
        mimetype: Optional[str] = None,
        filename: Optional[str] = None,
        ptt: bool = False,
        idempotency_key: Optional[str] = None,
    ) -> str:
        payload = self._build_media_payload(
            recipient, url=url, base64_data=base64_data, mimetype=mimetype, filename=filename
        )
        payload["ptt"] = bool(ptt)
        _, _, data = self._request(
            "POST",
            f"/api/sessions/{self._session_seg()}/messages/send-audio",
            payload,
            idempotency_key=idempotency_key,
            is_send=True,
        )
        return self._extract_message_id(data)

    def send_document(
        self,
        recipient: str,
        *,
        url: Optional[str] = None,
        base64_data: Optional[str] = None,
        mimetype: Optional[str] = None,
        filename: Optional[str] = None,
        caption: Optional[str] = None,
        idempotency_key: Optional[str] = None,
    ) -> str:
        payload = self._build_media_payload(
            recipient, url=url, base64_data=base64_data, mimetype=mimetype, filename=filename, caption=caption
        )
        _, _, data = self._request(
            "POST",
            f"/api/sessions/{self._session_seg()}/messages/send-document",
            payload,
            idempotency_key=idempotency_key,
            is_send=True,
        )
        return self._extract_message_id(data)

    # ── Webhooks (`CreateWebhookDto`) ────────────────────────────────────────

    def register_webhook(
        self,
        webhook_url: str,
        *,
        secret: str,
        events: Optional[Sequence[str]] = None,
        retry_count: Optional[int] = None,
    ) -> Dict[str, Any]:
        u = (webhook_url or "").strip()
        if not u.startswith(("http://127.0.0.1:", "http://localhost:")):
            raise OpenWaError("WEBHOOK_URL_MUST_BE_LOOPBACK", "Webhook URL must target 127.0.0.1/localhost")
        if not secret or len(secret.strip()) < 16:
            raise OpenWaError("OPENWA_WEBHOOK_SECRET_TOO_SHORT", "Webhook secret must be >= 16 characters")
        payload: Dict[str, Any] = {"url": u, "secret": secret.strip()}
        if events:
            payload["events"] = list(events)
        if retry_count is not None:
            payload["retryCount"] = max(0, min(10, int(retry_count)))
        _, _, data = self._request("POST", f"/api/sessions/{self._session_seg()}/webhooks", payload)
        return data

    def list_webhooks(self) -> Any:
        _, _, data = self._request("GET", f"/api/sessions/{self._session_seg()}/webhooks")
        return data

    def delete_webhook(self, webhook_id: str) -> None:
        wid = urllib.parse.quote((webhook_id or "").strip(), safe="-_.")
        if not wid:
            raise OpenWaError("INVALID_WEBHOOK_ID", "Webhook ID required")
        self._request("DELETE", f"/api/sessions/{self._session_seg()}/webhooks/{wid}")


def start_webhook_server(
    secret: str,
    on_event: Callable[[Dict[str, Any]], None],
    *,
    host: str = "127.0.0.1",
    port: int = 0,
    path: str = "/webhook",
    deduplicator: Optional[WebhookDeduplicator] = None,
) -> http.server.ThreadingHTTPServer:
    """Starts a loopback HTTP webhook receiver verifying `X-OpenWA-Signature` over raw bytes."""
    if host not in _LOOPBACK_HOSTS:
        raise OpenWaError("WEBHOOK_BIND_MUST_BE_LOOPBACK", "Refusing non-loopback webhook bind")
    if len(secret) < 16:
        raise OpenWaError("OPENWA_WEBHOOK_SECRET_TOO_SHORT", "Webhook secret must be >= 16 characters")
    dedup = deduplicator or WebhookDeduplicator()

    class _Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            if self.path.split("?", 1)[0] != path:
                self.send_response(404)
                self.end_headers()
                return
            length = int(self.headers.get("Content-Length") or "0")
            if length < 0 or length > 2 * 1024 * 1024:
                self.send_response(413)
                self.end_headers()
                return
            raw_body = self.rfile.read(length)
            sig = self.headers.get(OPENWA_SIGNATURE_HEADER, "")
            if not verify_openwa_signature(secret, raw_body, sig):
                self.send_response(401)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"error":"invalid signature"}')
                return
            try:
                event = parse_openwa_webhook(raw_body)
            except OpenWaError as exc:
                self.send_response(400)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"error": exc.code}).encode("utf-8"))
                return
            accepted = dedup.check_and_insert(event.get("idempotency_key"))
            if accepted:
                on_event(event)
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"ok": True, "duplicate": not accepted}).encode("utf-8"))

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return

    server = http.server.ThreadingHTTPServer((host, port), _Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server


def main(argv: Optional[List[str]] = None) -> int:
    args = argv if argv is not None else sys.argv[1:]
    if not args or args[0] in ("-h", "--help"):
        print("Usage: openwa_client.py <status|qr|send-text <phone> <text>> [--data-dir <path>]")
        return 0
    cmd = args[0]
    data_dir: Optional[pathlib.Path] = None
    if "--data-dir" in args:
        idx = args.index("--data-dir")
        if idx + 1 < len(args):
            data_dir = pathlib.Path(args[idx + 1])
    client = OpenWaClient.from_data_dir(data_dir)
    if cmd == "status":
        print(json.dumps(client.get_session_status(), indent=2))
    elif cmd == "qr":
        print(json.dumps(client.get_session_qr(), indent=2))
    elif cmd == "send-text" and len(args) >= 3:
        key = f"cli-{int(time.time() * 1000)}"
        msg_id = client.send_text(args[1], args[2], idempotency_key=key)
        print(json.dumps({"messageId": msg_id, "idempotencyKey": key}))
    else:
        print(f"Unknown command or missing arguments: {args}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
