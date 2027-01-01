"""Mock-server unit tests for openwa_client.py (stdlib only)."""

from __future__ import annotations

import hashlib
import hmac
import http.server
import json
import pathlib
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

from openwa_client import (
    ClientRateLimiter,
    OpenWaClient,
    OpenWaError,
    OpenWaRateLimitError,
    OpenWaRuntimeConfig,
    RetryPolicy,
    start_webhook_server,
)


class OpenWaClientMockTests(unittest.TestCase):
    def setUp(self) -> None:
        self.requests: list[tuple[str, str, dict[str, str], dict]] = []
        self.fail_once_paths: set[str] = set()
        self.rate_limit_next = False
        outer = self

        class _MockHandler(http.server.BaseHTTPRequestHandler):
            def _handle(self) -> None:
                length = int(self.headers.get("Content-Length") or "0")
                raw = self.rfile.read(length) if length else b""
                body = json.loads(raw.decode("utf-8")) if raw else {}
                headers = {k.lower(): v for k, v in self.headers.items()}
                outer.requests.append((self.command, self.path, headers, body))

                if outer.rate_limit_next:
                    outer.rate_limit_next = False
                    self._reply(429, {"retryAfterSeconds": 15})
                    return
                if self.path in outer.fail_once_paths:
                    outer.fail_once_paths.remove(self.path)
                    self._reply(503, {"error": "warming"})
                    return
                if self.path == "/api/health/ready":
                    self._reply(200, {"status": "ok"})
                elif self.path == "/api/sessions/cwc-test" and self.command == "GET":
                    self._reply(200, {"id": "cwc-test", "status": "connected"})
                elif self.path == "/api/sessions/cwc-test/qr":
                    self._reply(200, {"qr": "data:image/png;base64,AAA="})
                elif self.path.endswith("/messages/send-text"):
                    self._reply(201, {"id": "py-txt-1"})
                elif self.path.endswith("/messages/send-image"):
                    self._reply(201, {"id": "py-img-1"})
                elif self.path.endswith("/messages/send-video"):
                    self._reply(201, {"id": "py-vid-1"})
                elif self.path.endswith("/messages/send-audio"):
                    self._reply(201, {"id": "py-aud-1"})
                elif self.path.endswith("/messages/send-document"):
                    self._reply(201, {"id": "py-doc-1"})
                elif self.path == "/api/sessions/cwc-test/webhooks" and self.command == "POST":
                    self._reply(201, {"id": "wh-1"})
                elif self.path == "/api/sessions/cwc-test/webhooks" and self.command == "GET":
                    self._reply(200, [{"id": "wh-1"}])
                elif self.path == "/api/sessions/cwc-test/webhooks/wh-1" and self.command == "DELETE":
                    self._reply(204, None)
                else:
                    self._reply(404, {"error": "not found"})

            def _reply(self, code: int, payload) -> None:
                self.send_response(code)
                if payload is not None:
                    data = json.dumps(payload).encode("utf-8")
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                else:
                    self.end_headers()

            do_GET = _handle
            do_POST = _handle
            do_DELETE = _handle

            def log_message(self, format: str, *args) -> None:
                return

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _MockHandler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def test_config_loader_and_runtime_port_override(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = pathlib.Path(td)
            (d / "secrets.env").write_text(
                "API_MASTER_KEY=secret-master-key-0123456789abcdef\n"
                "OPENWA_WEBHOOK_SECRET=wh-secret-0123456789abcdef\n"
                "OPENWA_PORT=2785\n"
                "OPENWA_SESSION_ID=cwc-test\n",
                encoding="utf-8",
            )
            (d / "runtime.json").write_text(json.dumps({"active_port": self.port}), encoding="utf-8")
            cfg = OpenWaRuntimeConfig.load_from_data_dir(d)
            self.assertEqual(cfg.port, self.port)
            client = OpenWaClient.from_data_dir(d, rate_limiter=ClientRateLimiter(0, 0))
            self.assertEqual(client.get_session_status()["status"], "connected")

    def test_status_qr_text_media_webhooks_and_retry_without_duplicates(self) -> None:
        client = OpenWaClient(
            f"http://127.0.0.1:{self.port}",
            "cwc-test",
            "api-key-0123456789abcdef",
            retry_policy=RetryPolicy(max_attempts=2, base_backoff_s=0.01, max_backoff_s=0.02),
            rate_limiter=ClientRateLimiter(0.0, 0),
        )
        self.assertEqual(client.health_ready()["status"], "ok")
        self.assertEqual(client.get_session_status()["status"], "connected")
        self.assertIn("data:image/png", client.get_session_qr()["qr"])

        # Idempotent retry succeeds after transient 503
        self.fail_once_paths.add("/api/sessions/cwc-test/messages/send-text")
        self.assertEqual(client.send_text("+91 98765-43210", "Namaste", idempotency_key="txt-1"), "py-txt-1")
        self.assertEqual(client.send_image("+919876543210", url="https://example.com/menu.png", caption="Menu", idempotency_key="img-1"), "py-img-1")
        self.assertEqual(client.send_video("+919876543210", base64_data="AAAA", mimetype="video/mp4", filename="v.mp4", idempotency_key="vid-1"), "py-vid-1")
        self.assertEqual(client.send_audio("+919876543210", base64_data="BBBB", mimetype="audio/ogg", ptt=True, idempotency_key="aud-1"), "py-aud-1")
        self.assertEqual(client.send_document("+919876543210", base64_data="JVBERi0=", mimetype="application/pdf", filename="INV.pdf", caption="Bill", idempotency_key="doc-1"), "py-doc-1")
        self.assertEqual(client.register_webhook("http://127.0.0.1:49999/webhook", secret="wh-secret-0123456789abcdef", events=["message.received"], retry_count=2)["id"], "wh-1")
        self.assertEqual(client.list_webhooks()[0]["id"], "wh-1")
        client.delete_webhook("wh-1")

        # Server 429 raises OpenWaRateLimitError with retryAfterSeconds
        self.rate_limit_next = True
        with self.assertRaises(OpenWaRateLimitError) as ctx:
            client.send_text("+919876543210", "Too fast", idempotency_key="rl-1")
        self.assertEqual(ctx.exception.retry_after_seconds, 15.0)

        # Verify request payloads & headers
        txt_reqs = [r for r in self.requests if r[1].endswith("/send-text") and r[3].get("text") == "Namaste"]
        self.assertEqual(len(txt_reqs), 2)
        self.assertEqual(txt_reqs[0][2].get("idempotency-key"), "txt-1")
        self.assertEqual(txt_reqs[0][3].get("chatId"), "919876543210@c.us")

        # Non-idempotent POST refuses duplicate retry on 503
        self.fail_once_paths.add("/api/sessions/cwc-test/messages/send-text")
        before = len(self.requests)
        with self.assertRaises(OpenWaError):
            client.send_text("+919876543210", "NoKey")
        self.assertEqual(len(self.requests), before + 1)

    def test_local_rate_limit_and_webhook_hmac_dedup(self) -> None:
        client = OpenWaClient(
            f"http://127.0.0.1:{self.port}",
            "cwc-test",
            "api-key-0123456789abcdef",
            rate_limiter=ClientRateLimiter(min_gap_s=5.0, max_per_hour=10),
        )
        self.assertEqual(client.send_text("+919876543210", "First", idempotency_key="g-1"), "py-txt-1")
        with self.assertRaises(OpenWaRateLimitError):
            client.send_text("+919876543210", "Second", idempotency_key="g-2")

        secret = "wh-secret-0123456789abcdef"
        received: list[dict] = []
        srv = start_webhook_server(secret, received.append)
        try:
            wh_port = srv.server_address[1]
            raw = json.dumps({
                "event": "message.received",
                "sessionId": "cwc-test",
                "idempotencyKey": "evt-100",
                "data": {"from": "919876543210@c.us", "body": "MENU", "fromMe": False},
            }).encode("utf-8")
            sig = "sha256=" + hmac.new(secret.encode("utf-8"), raw, hashlib.sha256).hexdigest()

            # Bad signature -> 401
            bad_req = urllib.request.Request(
                f"http://127.0.0.1:{wh_port}/webhook",
                data=raw,
                headers={"Content-Type": "application/json", "X-OpenWA-Signature": "sha256=bad"},
                method="POST",
            )
            with self.assertRaises(urllib.error.HTTPError) as err:
                urllib.request.urlopen(bad_req, timeout=3)
            self.assertEqual(err.exception.code, 401)

            # Good signature twice -> accepted once, deduplicated second time
            for _ in range(2):
                good_req = urllib.request.Request(
                    f"http://127.0.0.1:{wh_port}/webhook",
                    data=raw,
                    headers={"Content-Type": "application/json", "X-OpenWA-Signature": sig},
                    method="POST",
                )
                with urllib.request.urlopen(good_req, timeout=3) as resp:
                    self.assertEqual(resp.status, 200)
            self.assertEqual(len(received), 1)
            self.assertEqual(received[0]["text"], "MENU")
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == "__main__":
    unittest.main()
