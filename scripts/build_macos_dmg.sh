#!/usr/bin/env bash
set -euo pipefail

# One-command macOS (arm64) build & DMG packager for BHOJANTRA.
# Bundles Local AI (assets/micro-llm/), QHD wallpaper (assets/wallpaper_qhd/),
# and optional pre-staged OpenWA runtime (build/openwa-bundle/macos-arm64/).

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

cargo build --release -p bhojantra-macos -p bhojantra-server -p bhojantra-print

APP="$REPO_ROOT/dist/BHOJANTRA.app"
BIN_DIR="$REPO_ROOT/dist/bin"
DMG="$REPO_ROOT/dist/BHOJANTRA-1.0.0-arm64.dmg"
STAGE="$REPO_ROOT/dist/dmg-stage"

rm -rf "$APP" "$STAGE" "$DMG"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$BIN_DIR"

cp "$REPO_ROOT/apps/macos/Info.plist" "$APP/Contents/Info.plist"
cp "$REPO_ROOT/apps/macos/BHOJANTRA.icns" "$APP/Contents/Resources/BHOJANTRA.icns"
cp "$REPO_ROOT/THIRD_PARTY_NOTICES.md" "$APP/Contents/Resources/THIRD_PARTY_NOTICES.md"
cp "$REPO_ROOT/target/release/bhojantra-macos" "$APP/Contents/MacOS/bhojantra-macos"
chmod +x "$APP/Contents/MacOS/bhojantra-macos"
cp "$REPO_ROOT/target/release/bhojantra-server" "$BIN_DIR/bhojantra-server"
cp "$REPO_ROOT/target/release/bhojantra-print-agent" "$BIN_DIR/bhojantra-print-agent"

if [ -d "$REPO_ROOT/assets/micro-llm" ]; then
  cp -R "$REPO_ROOT/assets/micro-llm" "$APP/Contents/Resources/micro-llm"
fi
if [ -d "$REPO_ROOT/assets/wallpaper_qhd" ]; then
  cp -R "$REPO_ROOT/assets/wallpaper_qhd" "$APP/Contents/Resources/wallpaper_qhd"
fi
if [ -d "$REPO_ROOT/build/openwa-bundle/macos-arm64" ]; then
  cp -R "$REPO_ROOT/build/openwa-bundle/macos-arm64" "$APP/Contents/Resources/openwa-bundle"
  if [ -f "$APP/Contents/Resources/openwa-bundle/OPENWA_LICENSE_MIT.txt" ]; then
    cp "$APP/Contents/Resources/openwa-bundle/OPENWA_LICENSE_MIT.txt" "$APP/Contents/Resources/OPENWA_LICENSE_MIT.txt"
  fi
fi

codesign --force --deep --sign - "$APP"
codesign --verify --verbose=2 "$APP"

mkdir -p "$STAGE"
ditto "$APP" "$STAGE/BHOJANTRA.app"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "BHOJANTRA 1.0.0" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"

echo "Built: $DMG"
