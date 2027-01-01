#!/usr/bin/env bash
# macOS launcher for BHOJANTRA OpenWA (WhatsApp) pre-planned Python setup.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if ! command -v python3 >/dev/null 2>&1; then
  if command -v brew >/dev/null 2>&1; then
    echo "Installing Python 3.12 via Homebrew..."
    brew install python@3.12
  else
    echo "Python 3 is required. Install Python 3 or Homebrew, then re-run this script."
    exit 1
  fi
fi

exec python3 "$SCRIPT_DIR/setup_openwa.py" "${@:-plan}"
