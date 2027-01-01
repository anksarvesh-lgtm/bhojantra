#!/usr/bin/env python3
"""
Pre-planned OpenWA WhatsApp setup orchestrator for BHOJANTRA desktop apps
(macOS & Windows ONLY — strictly excluded on Android).

Stdlib-only Python 3.9+ (zero pip installs required).
Isolated inside native/adapters/openwa/ per AGENTS.md adapter boundary.

Commands:
  python3 setup_openwa.py probe
  python3 setup_openwa.py plan [--mode node|docker]
  python3 setup_openwa.py run [--mode node|docker] [--dry-run | --yes]
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import secrets
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Dict, List, Optional, Tuple

ADAPTER_DIR = Path(__file__).resolve().parent
OPENWA_REPO_DIR = (ADAPTER_DIR / ".." / ".." / ".." / "OpenWA").resolve()
ENV_FILE = ADAPTER_DIR / ".env"
ENV_EXAMPLE = ADAPTER_DIR / ".env.example"
COMPOSE_FILE = ADAPTER_DIR / "docker-compose.yml"
DEFAULT_HEALTH_URLS = (
    "http://127.0.0.1:2785/api/health/ready",
    "http://127.0.0.1:2785/api/health",
    "http://127.0.0.1:2785/health",
    "http://127.0.0.1:2785/api/sessions",
)


def run_capture(cmd: List[str], timeout: int = 10) -> Tuple[int, str]:
    try:
        res = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=timeout,
            check=False,
        )
        return res.returncode, (res.stdout or "").strip()
    except (OSError, subprocess.SubprocessError) as exc:
        return -1, str(exc)


def first_line(text: str) -> str:
    for line in text.splitlines():
        s = line.strip()
        if s:
            return s[:160]
    return ""


def _candidate_node_dirs() -> List[Path]:
    dirs: List[Path] = []
    env_dir = os.environ.get("BHOJANTRA_BUNDLED_NODE_DIR", "").strip()
    if env_dir:
        dirs.append(Path(env_dir))
    if sys.platform == "darwin":
        dirs.extend([Path("/opt/homebrew/bin"), Path("/usr/local/bin")])
    elif sys.platform == "win32":
        dirs.append(Path(r"C:\Program Files\nodejs"))
        local_app = os.environ.get("LOCALAPPDATA", "").strip()
        if local_app:
            dirs.append(Path(local_app) / "Programs" / "nodejs")
    return dirs


def _is_in_dir(path_str: str, dir_env_var: str) -> bool:
    d = os.environ.get(dir_env_var, "").strip()
    if not d or not path_str:
        return False
    try:
        return Path(path_str).resolve().parent == Path(d).resolve()
    except OSError:
        return False


def check_tool_with_dirs(binary: str, version_args: List[str], extra_dirs: List[Path]) -> Tuple[bool, str, str]:
    exts = (".cmd", ".exe", "") if sys.platform == "win32" else ("",)
    for d in extra_dirs:
        if not d.is_dir():
            continue
        for ext in exts:
            cand = d / (binary + ext)
            if cand.is_file():
                rc, out = run_capture([str(cand), *version_args], timeout=8)
                ver = first_line(out) if rc == 0 else ""
                return True, str(cand), ver
    return check_tool(binary, version_args)


def _detect_bundle_ready() -> bool:
    bdir = os.environ.get("BHOJANTRA_OPENWA_BUNDLE_DIR", "").strip()
    if not bdir:
        return False
    root = Path(bdir)
    entry = root / "openwa" / "dist" / "main.js"
    dash = root / "openwa" / "dashboard" / "dist" / "index.html"
    node_bin = root / "node" / ("node.exe" if sys.platform == "win32" else "bin/node")
    return entry.is_file() and dash.is_file() and node_bin.is_file()


def check_tool(binary: str, version_args: List[str]) -> Tuple[bool, str, str]:
    path = shutil.which(binary)
    if not path:
        return False, "", ""
    rc, out = run_capture([path, *version_args], timeout=8)
    ver = first_line(out) if rc == 0 else ""
    return True, path, ver


def check_http_openwa(timeout: float = 1.5) -> Tuple[bool, str]:
    for url in DEFAULT_HEALTH_URLS:
        try:
            req = urllib.request.Request(url, method="GET")
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                if 200 <= resp.status < 500:
                    return True, f"{url} -> HTTP {resp.status}"
        except urllib.error.HTTPError as exc:
            # 401/403 proves OpenWA is live on loopback and enforcing API-key auth.
            if exc.code in (401, 403):
                return True, f"{url} -> HTTP {exc.code} (auth active)"
        except Exception:
            continue
    return False, "No HTTP response on 127.0.0.1:2785"


def parse_node_version(ver_str: str) -> Optional[Tuple[int, int, int]]:
    m = re.search(r"v?(\d+)\.(\d+)\.(\d+)", ver_str or "")
    if not m:
        return None
    return int(m.group(1)), int(m.group(2)), int(m.group(3))


def node_meets_openwa(ver_str: str, min_major: int = 22, min_minor: int = 19) -> bool:
    parsed = parse_node_version(ver_str)
    if not parsed:
        return False
    return (parsed[0], parsed[1]) >= (min_major, min_minor)


def probe_environment() -> Dict[str, object]:
    sys_name = sys.platform  # darwin | win32 | linux
    arch = platform.machine()

    py_ok = sys.version_info >= (3, 9)
    py_ver = platform.python_version()

    docker_found, docker_path, docker_ver = check_tool("docker", ["--version"])
    compose_found = False
    compose_ver = ""
    docker_running = False
    if docker_found:
        rc, out = run_capture([docker_path, "compose", "version"], timeout=8)
        compose_found = rc == 0
        compose_ver = first_line(out) if rc == 0 else ""
        rc_info, _ = run_capture([docker_path, "info", "--format", "{{.ServerVersion}}"], timeout=10)
        docker_running = rc_info == 0

    brew_found, brew_path, brew_ver = check_tool("brew", ["--version"]) if sys_name == "darwin" else (False, "", "")
    winget_found, winget_path, winget_ver = check_tool("winget", ["--version"]) if sys_name == "win32" else (False, "", "")
    wsl_found = False
    wsl_ready = False
    if sys_name == "win32":
        wsl_found, wsl_path, _ = check_tool("wsl", ["--status"])
        if wsl_found and wsl_path:
            rc_w, _ = run_capture([wsl_path, "--status"], timeout=8)
            wsl_ready = rc_w == 0

    node_dirs = _candidate_node_dirs()
    node_found, node_path, node_ver = check_tool_with_dirs("node", ["--version"], node_dirs)
    npm_found, npm_path, npm_ver = check_tool_with_dirs("npm", ["--version"], node_dirs)
    git_found, git_path, git_ver = check_tool("git", ["--version"])
    bundle_ready = _detect_bundle_ready()
    bundled_node_used = _is_in_dir(node_path, "BHOJANTRA_BUNDLED_NODE_DIR")
    bundled_python_used = _is_in_dir(sys.executable, "BHOJANTRA_BUNDLED_PYTHON_DIR")
    node_ok = bool(node_found and node_meets_openwa(node_ver) and (npm_found or bundle_ready))

    openwa_dockerfile = OPENWA_REPO_DIR / "Dockerfile"
    openwa_pkg = OPENWA_REPO_DIR / "package.json"
    healthy, health_detail = check_http_openwa()

    return {
        "os": sys_name,
        "arch": arch,
        "adapter_dir": str(ADAPTER_DIR),
        "openwa_repo_dir": str(OPENWA_REPO_DIR),
        "openwa_repo_found": openwa_pkg.is_file(),
        "openwa_dockerfile_found": openwa_dockerfile.is_file(),
        "env_file_exists": ENV_FILE.is_file(),
        "python": {"found": py_ok, "path": sys.executable, "version": py_ver},
        "docker": {
            "found": docker_found,
            "path": docker_path,
            "version": docker_ver,
            "running": docker_running,
            "compose_found": compose_found,
            "compose_version": compose_ver,
        },
        "brew": {"found": brew_found, "path": brew_path, "version": brew_ver},
        "winget": {"found": winget_found, "path": winget_path, "version": winget_ver},
        "wsl": {"found": wsl_found, "ready": wsl_ready},
        "node": {"found": node_found, "path": node_path, "version": node_ver},
        "node_meets_openwa": node_ok,
        "bundled_node_used": bundled_node_used,
        "bundled_python_used": bundled_python_used,
        "bundle_ready": bundle_ready,
        "npm": {"found": npm_found, "path": npm_path, "version": npm_ver},
        "git": {"found": git_found, "path": git_path, "version": git_ver},
        "openwa_healthy": healthy,
        "openwa_health_detail": health_detail,
    }


def make_step(
    step_id: str,
    title: str,
    command: List[str],
    status: str = "pending",
    requires_elevation: bool = False,
    manual_only: bool = False,
    note: str = "",
) -> Dict[str, object]:
    return {
        "id": step_id,
        "title": title,
        "command": command,
        "command_display": " ".join(command),
        "status": status,
        "requires_elevation": requires_elevation,
        "manual_only": manual_only,
        "note": note,
    }


def build_plan(probe: Dict[str, object], mode: str = "node") -> Dict[str, object]:
    os_name = str(probe["os"])
    steps: List[Dict[str, object]] = []

    py = probe["python"]
    assert isinstance(py, dict)
    py_tag = " (bundled)" if probe.get("bundled_python_used") else ""
    if py["found"]:
        steps.append(
            make_step(
                "check_python",
                f"Python ready ({py['version']}{py_tag})",
                [sys.executable, "--version"],
                status="skip_ready",
            )
        )
    elif os_name == "win32":
        steps.append(
            make_step(
                "install_python",
                "Install Python 3.12 via winget",
                [
                    "winget", "install", "-e", "--id", "Python.Python.3.12",
                    "--accept-source-agreements", "--accept-package-agreements",
                ],
                requires_elevation=True,
                note="Windows may show a UAC prompt.",
            )
        )
    elif os_name == "darwin":
        steps.append(
            make_step(
                "install_python",
                "Install Python 3.12 via Homebrew",
                ["brew", "install", "python@3.12"],
                note="Requires Homebrew.",
            )
        )

    if mode == "node":
        node = probe["node"]
        npm = probe["npm"]
        brew = probe["brew"]
        winget = probe["winget"]
        node_ok = bool(probe.get("node_meets_openwa"))
        node_tag = " · bundled" if probe.get("bundled_node_used") else ""
        bundle_ready = bool(probe.get("bundle_ready"))
        assert isinstance(node, dict) and isinstance(npm, dict) and isinstance(brew, dict) and isinstance(winget, dict)
        if node_ok:
            steps.append(
                make_step(
                    "check_node",
                    f"Node.js ready ({node['version']}{node_tag}, meets OpenWA >=22.19)",
                    [str(node.get("path") or "node"), "--version"],
                    status="skip_ready",
                )
            )
        elif os_name == "darwin":
            if brew["found"]:
                if node["found"]:
                    steps.append(
                        make_step(
                            "upgrade_node",
                            f"Upgrade Node.js ({node['version']} -> latest, OpenWA needs >=22.19)",
                            ["brew", "upgrade", "node"],
                            note="Upgrades Node.js via Homebrew to meet OpenWA engine requirement.",
                        )
                    )
                else:
                    steps.append(
                        make_step(
                            "install_node",
                            "Download & install latest Node.js via Homebrew",
                            ["brew", "install", "node"],
                            note="Installs latest Node.js (>=22.19) with npm.",
                        )
                    )
            else:
                steps.append(
                    make_step(
                        "install_node_manual",
                        "Download latest Node.js LTS (>=22.19) from nodejs.org",
                        ["open", "https://nodejs.org/en/download"],
                        manual_only=True,
                        note="Homebrew was not detected. Install Node.js LTS >=22.19 manually, then re-run.",
                    )
                )
        elif os_name == "win32":
            if winget["found"]:
                if node["found"]:
                    steps.append(
                        make_step(
                            "upgrade_node",
                            f"Upgrade Node.js LTS ({node['version']} -> latest, OpenWA needs >=22.19)",
                            [
                                "winget", "upgrade", "-e", "--id", "OpenJS.NodeJS.LTS",
                                "--accept-source-agreements", "--accept-package-agreements",
                            ],
                            requires_elevation=True,
                            note="Windows may show a UAC prompt. Reopen BHOJANTRA after upgrade so PATH refreshes.",
                        )
                    )
                else:
                    steps.append(
                        make_step(
                            "install_node",
                            "Download & install latest Node.js LTS (>=22.19) via winget",
                            [
                                "winget", "install", "-e", "--id", "OpenJS.NodeJS.LTS",
                                "--accept-source-agreements", "--accept-package-agreements",
                            ],
                            requires_elevation=True,
                            note="Installs Node.js LTS (>=22.19) for OpenWA. Reopen BHOJANTRA afterward if PATH needs refresh.",
                        )
                    )
            else:
                steps.append(
                    make_step(
                        "install_node_manual",
                        "Download latest Node.js LTS (>=22.19) from nodejs.org",
                        ["cmd", "/c", "start", "https://nodejs.org/en/download"],
                        manual_only=True,
                        note="winget was not detected on this Windows installation.",
                    )
                )
        else:
            steps.append(
                make_step(
                    "install_node_manual",
                    "Install latest Node.js LTS (>=22.19) from nodejs.org",
                    ["echo", "Install Node.js LTS >=22.19 from https://nodejs.org/en/download"],
                    manual_only=True,
                )
            )
        if bundle_ready:
            steps.append(
                make_step(
                    "bundled_openwa_ready",
                    "Built-in OpenWA sidecar ready (auto-started on 127.0.0.1:2785)",
                    ["internal:bundled_openwa"],
                    status="skip_ready",
                    note="Uses bundled Node.js + Python + OpenWA with auto-generated secrets — no manual setup required.",
                )
            )
            return {"mode": mode, "os": os_name, "steps": steps}
        steps.append(
            make_step(
                "prepare_env",
                "Create native/adapters/openwa/.env with CSPRNG loopback secrets",
                ["internal:ensure_env"],
                status="skip_ready" if probe["env_file_exists"] else "pending",
                note="Secrets are written locally (0600 on macOS) and never printed.",
            )
        )
        npm_bin = str(npm.get("path") or "npm")
        if not probe["openwa_repo_found"]:
            steps.append(
                make_step(
                    "clone_openwa",
                    "Clone upstream OpenWA beside native/ (MIT License)",
                    ["git", "clone", "--depth", "1", "https://github.com/rmyndharis/OpenWA.git", str(OPENWA_REPO_DIR)],
                    note="Clones MIT-licensed upstream OpenWA beside native/ when online.",
                )
            )
        steps.append(
            make_step(
                "npm_ci",
                "Install OpenWA dependencies (local Node mode)",
                [npm_bin, "--prefix", str(OPENWA_REPO_DIR), "ci"],
                note="Runs inside ../../../OpenWA without Docker.",
            )
        )
        steps.append(
            make_step(
                "start_openwa_node",
                "Start OpenWA API server on 127.0.0.1:2785",
                [npm_bin, "--prefix", str(OPENWA_REPO_DIR), "run", "start"],
                manual_only=True,
                note="Long-running server — or use the bundled OpenWA sidecar launched automatically by BHOJANTRA.",
            )
        )
        return {"mode": mode, "os": os_name, "steps": steps}

    # Docker mode (recommended)
    docker = probe["docker"]
    brew = probe["brew"]
    winget = probe["winget"]
    wsl = probe["wsl"]
    assert isinstance(docker, dict) and isinstance(brew, dict) and isinstance(winget, dict) and isinstance(wsl, dict)

    if os_name == "darwin":
        if not brew["found"] and not docker["found"]:
            steps.append(
                make_step(
                    "install_brew_manual",
                    "Install Homebrew (official pkg) or download Docker Desktop manually",
                    ["open", "https://www.docker.com/products/docker-desktop/"],
                    manual_only=True,
                    note="We never execute remote curl|sh scripts silently. Install Docker Desktop from docker.com or install Homebrew first.",
                )
            )
        if docker["found"]:
            steps.append(
                make_step(
                    "check_docker",
                    f"Docker CLI ready ({docker['version']})",
                    ["docker", "--version"],
                    status="skip_ready",
                )
            )
        elif brew["found"]:
            steps.append(
                make_step(
                    "install_docker",
                    "Install Docker Desktop via Homebrew",
                    ["brew", "install", "--cask", "docker"],
                    requires_elevation=True,
                    note="macOS may prompt for administrator password.",
                )
            )
        if not docker["running"]:
            steps.append(
                make_step(
                    "start_docker",
                    "Launch Docker Desktop daemon",
                    ["open", "-a", "Docker"],
                    note="Waits up to 90s for Docker engine to report ready.",
                )
            )
    elif os_name == "win32":
        if not wsl["ready"]:
            steps.append(
                make_step(
                    "enable_wsl",
                    "Check / install WSL2 for Docker Desktop",
                    ["wsl", "--install", "--no-distribution"],
                    requires_elevation=True,
                    note="Windows may prompt for UAC elevation and a reboot.",
                )
            )
        if docker["found"]:
            steps.append(
                make_step(
                    "check_docker",
                    f"Docker CLI ready ({docker['version']})",
                    ["docker", "--version"],
                    status="skip_ready",
                )
            )
        elif winget["found"]:
            steps.append(
                make_step(
                    "install_docker",
                    "Install Docker Desktop via winget",
                    [
                        "winget", "install", "-e", "--id", "Docker.DockerDesktop",
                        "--accept-source-agreements", "--accept-package-agreements",
                    ],
                    requires_elevation=True,
                    note="Windows may prompt for UAC approval.",
                )
            )
        else:
            steps.append(
                make_step(
                    "install_docker_manual",
                    "Download Docker Desktop for Windows",
                    ["cmd", "/c", "start", "https://www.docker.com/products/docker-desktop/"],
                    manual_only=True,
                    note="winget was not detected on this Windows installation.",
                )
            )
        if not docker["running"]:
            steps.append(
                make_step(
                    "start_docker",
                    "Launch Docker Desktop",
                    ["cmd", "/c", "start", "", r"C:\Program Files\Docker\Docker\Docker Desktop.exe"],
                    note="Waits up to 90s for Docker engine to report ready.",
                )
            )
    else:
        if not docker["found"]:
            steps.append(
                make_step(
                    "install_docker_linux",
                    "Install Docker Engine & Compose plugin",
                    ["echo", "Install Docker Engine via your distribution package manager."],
                    manual_only=True,
                )
            )

    steps.append(
        make_step(
            "prepare_env",
            "Create native/adapters/openwa/.env with CSPRNG loopback secrets",
            ["internal:ensure_env"],
            status="skip_ready" if probe["env_file_exists"] else "pending",
            note="Binds strictly to 127.0.0.1:2785; keys are never printed.",
        )
    )

    if not probe["openwa_repo_found"]:
        steps.append(
            make_step(
                "clone_openwa",
                "Clone upstream OpenWA beside native/ (MIT License)",
                ["git", "clone", "--depth", "1", "https://github.com/rmyndharis/OpenWA.git", str(OPENWA_REPO_DIR)],
                note="Clones MIT-licensed upstream OpenWA beside native/ when online.",
            )
        )

    steps.append(
        make_step(
            "compose_up",
            "Build & start isolated OpenWA container (127.0.0.1:2785)",
            ["docker", "compose", "-f", str(COMPOSE_FILE), "up", "-d", "--build"],
            note="Preserves OpenWA MIT LICENSE and loopback-only port binding.",
        )
    )
    steps.append(
        make_step(
            "verify_health",
            "Verify OpenWA loopback health on http://127.0.0.1:2785",
            ["internal:wait_health"],
            note="Polls up to 45s for OpenWA HTTP readiness.",
        )
    )

    return {"mode": mode, "os": os_name, "steps": steps}


def ensure_env_file() -> str:
    if ENV_FILE.is_file():
        return "existing .env kept intact"
    base = ENV_EXAMPLE.read_text(encoding="utf-8") if ENV_EXAMPLE.is_file() else (
        "BIND_HOST=0.0.0.0\nPORT=2785\nENGINE_TYPE=whatsapp-web.js\nAUTO_START_SESSIONS=true\n"
        "DATABASE_TYPE=sqlite\nDATABASE_NAME=./data/openwa.sqlite\nDATABASE_SYNCHRONIZE=true\n"
        "REDIS_ENABLED=false\nQUEUE_ENABLED=false\nCACHE_ENABLED=false\n"
    )
    api_key = secrets.token_hex(24)
    wh_secret = secrets.token_hex(32)
    extra = (
        "\n# Generated locally by setup_openwa.py — keep secret, never commit.\n"
        f"API_MASTER_KEY={api_key}\n"
        f"WEBHOOK_SECRET={wh_secret}\n"
        f"BHOJANTRA_OPENWA_API_KEY={api_key}\n"
        f"BHOJANTRA_MESSAGING_WEBHOOK_SECRET={wh_secret}\n"
    )
    ENV_FILE.write_text(base + extra, encoding="utf-8")
    if sys.platform != "win32":
        try:
            os.chmod(ENV_FILE, 0o600)
        except OSError:
            pass
    return f"created {ENV_FILE.name} with fresh CSPRNG loopback keys (redacted)"


def wait_for_docker_daemon(timeout_s: int = 90) -> bool:
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        rc, _ = run_capture(["docker", "info", "--format", "{{.ServerVersion}}"], timeout=8)
        if rc == 0:
            return True
        time.sleep(3)
    return False


def wait_for_openwa_health(timeout_s: int = 45) -> Tuple[bool, str]:
    deadline = time.time() + timeout_s
    last_detail = "not reachable yet"
    while time.time() < deadline:
        ok, detail = check_http_openwa(timeout=1.5)
        last_detail = detail
        if ok:
            return True, detail
        time.sleep(2)
    return False, last_detail


def execute_plan(plan: Dict[str, object], dry_run: bool) -> int:
    steps = plan["steps"]
    assert isinstance(steps, list)
    total = len(steps)
    mode = plan["mode"]
    print(f"[INFO] OpenWA setup mode={mode} os={plan['os']} dry_run={dry_run}", flush=True)

    for idx, step in enumerate(steps, start=1):
        sid = step["id"]
        title = step["title"]
        cmd = step["command"]
        status = step["status"]
        manual_only = bool(step["manual_only"])

        print(f"[STEP {idx}/{total}] {title}", flush=True)
        print(f"  CMD: {' '.join(cmd)}", flush=True)
        if step.get("note"):
            print(f"  NOTE: {step['note']}", flush=True)

        if status == "skip_ready":
            print("  [OK] Already ready - skipped.", flush=True)
            continue
        if manual_only:
            print("  [MANUAL] User action required; stopping auto-run cleanly.", flush=True)
            return 2 if not dry_run else 0
        if dry_run:
            print("  [DRY-RUN] Would execute.", flush=True)
            continue

        if sid == "prepare_env":
            msg = ensure_env_file()
            print(f"  [OK] {msg}", flush=True)
            continue
        if sid == "verify_health":
            ok, detail = wait_for_openwa_health(timeout_s=45)
            if ok:
                print(f"  [OK] OpenWA responding: {detail}", flush=True)
                continue
            print(f"  [ERR] OpenWA health check timed out: {detail}", flush=True)
            return 1

        try:
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                cwd=str(ADAPTER_DIR),
            )
            assert proc.stdout is not None
            for line in proc.stdout:
                print(f"  | {line.rstrip()}", flush=True)
            rc = proc.wait()
        except OSError as exc:
            print(f"  [ERR] Failed to run command: {exc}", flush=True)
            return 1

        if rc != 0:
            print(f"  [ERR] Command exited with code {rc}", flush=True)
            return rc

        if sid == "start_docker":
            print("  [INFO] Waiting for Docker engine daemon (up to 90s)...", flush=True)
            if not wait_for_docker_daemon(timeout_s=90):
                print("  [ERR] Docker daemon did not become ready in time. Open Docker Desktop and retry.", flush=True)
                return 1
            print("  [OK] Docker engine ready.", flush=True)
        else:
            print("  [OK] Step completed.", flush=True)

    print("[DONE] OpenWA setup plan finished.", flush=True)
    return 0


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8", errors="replace")
            except Exception:
                pass
    parser = argparse.ArgumentParser(description="BHOJANTRA OpenWA desktop setup orchestrator")
    sub = parser.add_subparsers(dest="action", required=True)

    sub.add_parser("probe", help="Inspect Python, Docker, Compose, brew/winget, Node, OpenWA")

    p_plan = sub.add_parser("plan", help="Print ordered pre-planned setup steps as JSON")
    p_plan.add_argument("--mode", choices=("node", "docker"), default="node")

    p_run = sub.add_parser("run", help="Execute pre-planned setup steps")
    p_run.add_argument("--mode", choices=("node", "docker"), default="node")
    p_run.add_argument("--dry-run", action="store_true", help="Preview commands without executing")
    p_run.add_argument("--yes", action="store_true", help="Confirm execution of install/start commands")

    args = parser.parse_args()
    probe = probe_environment()

    if args.action == "probe":
        print(json.dumps(probe, indent=2))
        return 0
    if args.action == "plan":
        print(json.dumps(build_plan(probe, mode=args.mode), indent=2))
        return 0
    if args.action == "run":
        if not args.dry_run and not args.yes:
            print("[ERR] Refusing non-dry-run execution without explicit --yes consent.", file=sys.stderr)
            return 2
        plan = build_plan(probe, mode=args.mode)
        return execute_plan(plan, dry_run=bool(args.dry_run))
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
