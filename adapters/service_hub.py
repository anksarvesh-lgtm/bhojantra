#!/usr/bin/env python3
"""Unified BHOJANTRA One-App Service Hub (stdlib Python only, zero pip deps).

Probes, bootstraps CSPRNG .env files, and starts/stops all isolated loopback
open-source services as one unified app environment:
  - OpenWA WhatsApp Gateway (MIT, :2785, Docker OR native Node.js SQLite mode)
  - Frappe HRMS (GPL v3, :8001)
  - ERPNext Accounting (GPL v3, :8002)
  - URY Restaurant POS (AGPL v3, :8003)
  - OrderRestro POS (AGPL v3, :8004)
  - BHOJANTRA Core Server (:8787)
  - Micro-LLM (MIT pure-Rust embedded)
  - SEB Kiosk Lockdown (MPL-2.0 adapter + native OS hooks)
  - MobileFaceNet-192 (BSD-3-Clause Android TFLite)
"""

import json
import os
import secrets
import shutil
import socket
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path
from typing import Dict, List, Tuple

ADAPTERS_DIR = Path(__file__).resolve().parent
NATIVE_DIR = ADAPTERS_DIR.parent
ROOT_DIR = NATIVE_DIR.parent

SERVICES = [
    {
        "id": "openwa",
        "name": "OpenWA WhatsApp Gateway",
        "license": "MIT",
        "port": 2785,
        "health_urls": [
            "http://127.0.0.1:2785/api/health/ready",
            "http://127.0.0.1:2785/api/health",
        ],
        "compose": ADAPTERS_DIR / "openwa" / "docker-compose.yml",
        "upstream": ROOT_DIR / "OpenWA",
        "env": ADAPTERS_DIR / "openwa" / ".env",
    },
    {
        "id": "hrms",
        "name": "Frappe HRMS",
        "license": "GPL-3.0",
        "port": 8001,
        "health_urls": ["http://127.0.0.1:8001/api/method/ping"],
        "compose": ADAPTERS_DIR / "hrms" / "docker-compose.yml",
        "upstream": ROOT_DIR / "hrms",
        "env": ADAPTERS_DIR / "hrms" / ".env",
    },
    {
        "id": "erpnext",
        "name": "ERPNext Accounting",
        "license": "GPL-3.0",
        "port": 8002,
        "health_urls": ["http://127.0.0.1:8002/api/method/ping"],
        "compose": ADAPTERS_DIR / "erpnext" / "docker-compose.yml",
        "upstream": ROOT_DIR / "erpnext",
        "env": ADAPTERS_DIR / "erpnext" / ".env",
    },
    {
        "id": "ury",
        "name": "URY Restaurant POS",
        "license": "AGPL-3.0",
        "port": 8003,
        "health_urls": ["http://127.0.0.1:8003/api/method/ping"],
        "compose": ADAPTERS_DIR / "ury" / "docker-compose.yml",
        "upstream": ROOT_DIR / "ury",
        "env": ADAPTERS_DIR / "ury" / ".env",
    },
    {
        "id": "orderrestro",
        "name": "OrderRestro POS",
        "license": "AGPL-3.0",
        "port": 8004,
        "health_urls": ["http://127.0.0.1:8004/api/health"],
        "compose": ADAPTERS_DIR / "orderrestro" / "docker-compose.yml",
        "upstream": ROOT_DIR / "orderrestro",
        "env": ADAPTERS_DIR / "orderrestro" / ".env",
    },
]


def tcp_open(port: int, timeout: float = 0.25) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=timeout):
            return True
    except OSError:
        return False


def http_probe(urls: List[str], timeout: float = 0.8) -> Tuple[bool, str]:
    for url in urls:
        try:
            req = urllib.request.Request(url, method="GET")
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                if 200 <= resp.status < 400:
                    return True, f"HTTP {resp.status} ({url})"
        except urllib.error.HTTPError as e:
            if e.code in (401, 403):
                return True, f"HTTP {e.code} auth-gated ({url})"
        except Exception:
            continue
    return False, "unreachable"


def init_env_files() -> Dict[str, str]:
    results: Dict[str, str] = {}
    templates = {
        "openwa": (
            f"BIND_HOST=0.0.0.0\nPORT=2785\nENGINE_TYPE=whatsapp-web.js\n"
            f"AUTO_START_SESSIONS=true\nDATABASE_TYPE=sqlite\n"
            f"DATABASE_NAME=./data/openwa.sqlite\nDATABASE_SYNCHRONIZE=true\n"
            f"REDIS_ENABLED=false\nQUEUE_ENABLED=false\nCACHE_ENABLED=false\n"
            f"API_MASTER_KEY={secrets.token_hex(32)}\n"
            f"WEBHOOK_SECRET={secrets.token_hex(32)}\n"
        ),
        "hrms": (
            f"HRMS_IMAGE=frappe/erpnext:v15\nFRAPPE_SITE_NAME_HEADER=hrms.local\n"
            f"DB_ROOT_PASSWORD={secrets.token_hex(16)}\n"
        ),
        "erpnext": (
            f"ERPNEXT_IMAGE=frappe/erpnext:v15\nFRAPPE_SITE_NAME_HEADER=erpnext.local\n"
            f"DB_ROOT_PASSWORD={secrets.token_hex(16)}\n"
        ),
        "ury": (
            f"URY_IMAGE=frappe/erpnext:v15\nFRAPPE_SITE_NAME_HEADER=ury.local\n"
            f"DB_ROOT_PASSWORD={secrets.token_hex(16)}\n"
        ),
        "orderrestro": (
            f"POSTGRES_PASSWORD={secrets.token_hex(16)}\n"
            f"JWT_SECRET={secrets.token_hex(32)}\n"
            f"SYNC_API_KEY={secrets.token_hex(24)}\n"
            f"CORS_ORIGIN=http://127.0.0.1:8787\n"
        ),
    }
    for svc in SERVICES:
        env_path: Path = svc["env"]
        if env_path.exists():
            results[svc["id"]] = f"exists ({env_path})"
        else:
            env_path.write_text(templates[svc["id"]], encoding="utf-8")
            try:
                os.chmod(env_path, 0o600)
            except OSError:
                pass
            results[svc["id"]] = f"created ({env_path})"
    return results


def probe_all() -> Dict:
    docker_bin = shutil.which("docker")
    node_bin = shutil.which("node")
    items = []
    for svc in SERVICES:
        tcp = tcp_open(svc["port"])
        healthy, detail = http_probe(svc["health_urls"]) if tcp else (False, "port closed")
        items.append({
            "id": svc["id"],
            "name": svc["name"],
            "license": svc["license"],
            "port": svc["port"],
            "upstream_present": svc["upstream"].is_dir(),
            "env_present": svc["env"].is_file(),
            "tcp_open": tcp,
            "healthy": healthy,
            "detail": detail,
        })
    embedded = [
        {
            "id": "bhojantra-server",
            "name": "BHOJANTRA Core Server",
            "port": 8787,
            "healthy": tcp_open(8787),
        },
        {
            "id": "micro-llm",
            "name": "Micro-LLM & Voice (Pure Rust)",
            "present": (ROOT_DIR / "micro-llm" / "esp32-llm" / "data" / "stories260K.bin").is_file(),
        },
        {
            "id": "seb-lockdown",
            "name": "SEB Kiosk Lockdown (MPL-2.0)",
            "present": (ADAPTERS_DIR / "seb-lockdown" / "LICENSE.txt").is_file(),
        },
        {
            "id": "mobilefacenet-192",
            "name": "MobileFaceNet-192 TFLite (Android)",
            "present": (NATIVE_DIR / "apps" / "android" / "app" / "src" / "main" / "assets" / "mobilefacenet.tflite").is_file(),
        },
    ]
    return {
        "docker_available": bool(docker_bin),
        "docker_path": docker_bin or "",
        "node_available": bool(node_bin),
        "node_path": node_bin or "",
        "services": items,
        "embedded": embedded,
    }


def start_service(target: str) -> int:
    init_env_files()
    selected = SERVICES if target == "all" else [s for s in SERVICES if s["id"] == target]
    if not selected:
        print(f"Unknown service: {target}", file=sys.stderr)
        return 2
    docker_bin = shutil.which("docker")
    rc = 0
    for svc in selected:
        if docker_bin:
            cmd = [docker_bin, "compose", "-f", str(svc["compose"]), "up", "-d"]
            print(f"[start:{svc['id']}] {' '.join(cmd)}", flush=True)
            res = subprocess.run(cmd)
            if res.returncode != 0:
                rc = res.returncode
        elif svc["id"] == "openwa" and shutil.which("node"):
            print(
                f"[start:openwa] Docker unavailable; install deps & launch via Node SQLite:\n"
                f"  cd \"{svc['upstream']}\" && cp .env.minimal .env && npm install && npm run start:prod",
                flush=True,
            )
        else:
            print(
                f"[start:{svc['id']}] Docker not installed. Install Docker Desktop then run:\n"
                f"  docker compose -f \"{svc['compose']}\" up -d",
                flush=True,
            )
            rc = 1
    return rc


def stop_service(target: str) -> int:
    docker_bin = shutil.which("docker")
    if not docker_bin:
        print("Docker not installed — nothing to stop via Compose.")
        return 0
    selected = SERVICES if target == "all" else [s for s in SERVICES if s["id"] == target]
    rc = 0
    for svc in selected:
        cmd = [docker_bin, "compose", "-f", str(svc["compose"]), "down"]
        res = subprocess.run(cmd)
        if res.returncode != 0:
            rc = res.returncode
    return rc


def main() -> int:
    if len(sys.argv) < 2:
        print("Usage: service_hub.py <probe|env-init|start <id|all>|stop <id|all>>")
        return 1
    action = sys.argv[1].lower()
    if action == "probe":
        print(json.dumps(probe_all(), indent=2))
        return 0
    if action == "env-init":
        print(json.dumps(init_env_files(), indent=2))
        return 0
    if action == "start":
        return start_service(sys.argv[2] if len(sys.argv) > 2 else "all")
    if action == "stop":
        return stop_service(sys.argv[2] if len(sys.argv) > 2 else "all")
    print(f"Unknown action: {action}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
