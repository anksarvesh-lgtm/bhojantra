#!/usr/bin/env bash
set -euo pipefail

# One-command macOS (arm64) build, signing/notarization, and styled DMG packager for BHOJANTRA.
# Package ID: restr.agrigence.in
#
# Optional official signing & notarization (eliminates Gatekeeper warnings on other Macs):
#   MACOS_CODESIGN_IDENTITY="Developer ID Application: Agrigence (TEAMID)"
#   NOTARY_KEYCHAIN_PROFILE="bhojantra-notary"   (or APPLE_ID + APPLE_TEAM_ID + APPLE_APP_PASSWORD)
# Falls back cleanly to ad-hoc signing when no Developer ID identity is set.

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

cargo build --release -p bhojantra-macos -p bhojantra-server -p bhojantra-print

APP="$REPO_ROOT/dist/BHOJANTRA.app"
BIN_DIR="$REPO_ROOT/dist/bin"
DMG="$REPO_ROOT/dist/BHOJANTRA-1.1.1-arm64.dmg"
RW_DMG="$REPO_ROOT/dist/BHOJANTRA-rw.dmg"
STAGE="$REPO_ROOT/dist/dmg-stage"
ENTITLEMENTS="$REPO_ROOT/apps/macos/entitlements.plist"
DMG_BG="$REPO_ROOT/assets/branding/dmg-background.tiff"
if [ ! -f "$DMG_BG" ]; then
  DMG_BG="$REPO_ROOT/assets/branding/dmg-background.png"
fi
DMG_BG_NAME="$(basename "$DMG_BG")"
VOL_NAME="BHOJANTRA 1.1.1"

rm -rf "$APP" "$STAGE" "$DMG" "$RW_DMG"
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

# Sign with Hardened Runtime + entitlements when a Developer ID identity is supplied
if [ -n "${MACOS_CODESIGN_IDENTITY:-}" ]; then
  echo "Signing with Developer ID: $MACOS_CODESIGN_IDENTITY"
  codesign --force --deep --options runtime --timestamp \
    --entitlements "$ENTITLEMENTS" \
    --sign "$MACOS_CODESIGN_IDENTITY" "$APP"
else
  echo "No MACOS_CODESIGN_IDENTITY set; using ad-hoc signature (see docs/SIGNING_AND_TRUST.md)."
  codesign --force --deep --sign - "$APP"
fi
codesign --verify --verbose=2 "$APP"

# Build styled Retina Finder DMG (800x500 pt window, branded drag-to-Applications art)
mkdir -p "$STAGE/.background"
ditto "$APP" "$STAGE/BHOJANTRA.app"
ln -s /Applications "$STAGE/Applications"
if [ -f "$DMG_BG" ]; then
  cp "$DMG_BG" "$STAGE/.background/$DMG_BG_NAME"
fi

hdiutil create -volname "$VOL_NAME" -srcfolder "$STAGE" -ov -format UDRW -fs HFS+ "$RW_DMG"
MOUNT_DIR="/Volumes/$VOL_NAME"
if hdiutil attach -readwrite -noverify -noautoopen "$RW_DMG" -mountpoint "$MOUNT_DIR" >/dev/null 2>&1; then
  if [ -f "$DMG_BG" ] && command -v osascript >/dev/null 2>&1; then
    osascript <<APPLESCRIPT || true
tell application "Finder"
  tell disk "$VOL_NAME"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set pathbar visible of container window to false
    set sidebar width of container window to 0
    set the bounds of container window to {200, 120, 1000, 688}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 128
    set text size of viewOptions to 13
    set background picture of viewOptions to file ".background:$DMG_BG_NAME"
    set position of item "BHOJANTRA.app" of container window to {210, 240}
    set position of item "Applications" of container window to {590, 240}
    close
    open
    update without registering applications
    delay 2
  end tell
end tell
APPLESCRIPT
  fi
  sync
  hdiutil detach "$MOUNT_DIR" >/dev/null 2>&1 || hdiutil detach -force "$MOUNT_DIR" >/dev/null 2>&1 || true
  hdiutil convert "$RW_DMG" -format UDZO -imagekey zlib-level=9 -o "$DMG"
  rm -f "$RW_DMG"
else
  rm -f "$RW_DMG"
  hdiutil create -volname "$VOL_NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
fi
rm -rf "$STAGE"

# Optional Apple Notarization + Stapling (requires Developer ID signature)
if [ -n "${MACOS_CODESIGN_IDENTITY:-}" ]; then
  if [ -n "${NOTARY_KEYCHAIN_PROFILE:-}" ]; then
    xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_KEYCHAIN_PROFILE" --wait
    xcrun stapler staple "$DMG"
    spctl -a -vvv -t install "$DMG" || true
  elif [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ] && [ -n "${APPLE_APP_PASSWORD:-}" ]; then
    xcrun notarytool submit "$DMG" \
      --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD" --wait
    xcrun stapler staple "$DMG"
    spctl -a -vvv -t install "$DMG" || true
  fi
fi

shasum -a 256 "$DMG" > "$REPO_ROOT/dist/SHA256SUMS-macos.txt"
cat "$REPO_ROOT/dist/SHA256SUMS-macos.txt"
echo "Built: $DMG"
