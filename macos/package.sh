#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$PROJECT_DIR/dist"
BIN_NAME="EH-Web-Darwin-arm"
APP_BUNDLE_NAME="EH Web.app"
DMG_NAME="EH-Web-Darwin-arm.dmg"
DMG_OUTPUT="$DIST_DIR/$DMG_NAME"
VERSION="1.4.2"

# 1. Build jcon-darwin.lib if missing or outdated
if [[ -x "$PROJECT_DIR/jm/build-darwin.sh" ]]; then
  if [[ ! -f "$PROJECT_DIR/libs/jm/jcon-darwin.lib" || "$PROJECT_DIR/jm/src/lib.rs" -nt "$PROJECT_DIR/libs/jm/jcon-darwin.lib" ]]; then
    "$PROJECT_DIR/jm/build-darwin.sh"
  fi
elif [[ ! -f "$PROJECT_DIR/libs/jm/jcon-darwin.lib" ]]; then
  echo "Missing libs/jm/jcon-darwin.lib and jm/build-darwin.sh." >&2
  exit 1
fi

# 2. Build Rust FFI static library (aarch64-apple-darwin)
cargo build \
  --offline \
  --release \
  --target aarch64-apple-darwin \
  --manifest-path "$SCRIPT_DIR/bridge/Cargo.toml"

# 3. Build Swift library & executable (arm64)
MODULE_CACHE="$SCRIPT_DIR/.build/module-cache"
mkdir -p "$MODULE_CACHE"
(
  cd "$SCRIPT_DIR"
  CLANG_MODULE_CACHE_PATH="$MODULE_CACHE" \
  SWIFTPM_CUSTOM_CACHE_PATH="$SCRIPT_DIR/.build/swiftpm-cache" \
  swift build \
    --disable-sandbox \
    -c release \
    --arch arm64 \
    -Xswiftc -module-cache-path -Xswiftc "$MODULE_CACHE" \
    -Xcc -fmodules-cache-path="$MODULE_CACHE"
)

# SwiftPM may use the Xcode build system or the native build system.
BIN_DIR="$(cd "$SCRIPT_DIR" && swift build --disable-sandbox -c release --arch arm64 --show-bin-path)"
BINARY="$BIN_DIR/$BIN_NAME"
if [[ ! -f "$BINARY" ]]; then
  echo "Built executable not found: $BINARY" >&2
  exit 1
fi

# 4. Generate AppIcon.icns from public/app.png
WORK_TMP="$SCRIPT_DIR/.build/staging/dmg.$$"
rm -rf "$WORK_TMP"
DMG_ROOT="$WORK_TMP/dmg-root"
APP_STAGING="$DMG_ROOT/$APP_BUNDLE_NAME"
mkdir -p "$APP_STAGING/Contents/MacOS" "$APP_STAGING/Contents/Resources"
trap 'rm -rf "$WORK_TMP"' EXIT

SRC_PNG="$PROJECT_DIR/public/app.png"
if [[ -f "$SRC_PNG" ]]; then
  ICON_PNG="$WORK_TMP/AppIcon-1024.png"
  if [[ -f "$SCRIPT_DIR/make-app-icon.swift" ]]; then
    CLANG_MODULE_CACHE_PATH="$MODULE_CACHE" \
    swift -module-cache-path "$MODULE_CACHE" "$SCRIPT_DIR/make-app-icon.swift" "$SRC_PNG" "$ICON_PNG" >/dev/null
    sips -s format icns -z 512 512 "$ICON_PNG" --out "$APP_STAGING/Contents/Resources/AppIcon.icns" >/dev/null
  else
    sips -s format icns -z 512 512 "$SRC_PNG" --out "$APP_STAGING/Contents/Resources/AppIcon.icns" >/dev/null
  fi
fi

# 5. Assemble "EH Web.app" in staging
cp "$BINARY" "$APP_STAGING/Contents/MacOS/$BIN_NAME"
chmod +x "$APP_STAGING/Contents/MacOS/$BIN_NAME"

cat > "$APP_STAGING/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>EH Web</string>
  <key>CFBundleExecutable</key>
  <string>$BIN_NAME</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.andyzhang.eh-web</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>EH Web</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
  </dict>
</dict>
</plist>
EOF

# Sign the independent menu bar application before its enclosing controller.
AGENT="$APP_STAGING/Contents/Helpers/EH Web Service.app"
mkdir -p "$AGENT/Contents/MacOS" "$AGENT/Contents/Resources"
cp "$BIN_DIR/EHWebAgent" "$AGENT/Contents/MacOS/EHWebAgent"
cp "$APP_STAGING/Contents/Resources/AppIcon.icns" "$AGENT/Contents/Resources/"
cp "$APP_STAGING/Contents/Info.plist" "$AGENT/Contents/Info.plist"
AGENT_INFO="$AGENT/Contents/Info.plist"
plutil -replace CFBundleIdentifier -string com.andyzhang.eh-web.agent "$AGENT_INFO"
plutil -replace CFBundleExecutable -string EHWebAgent "$AGENT_INFO"
plutil -replace CFBundleDisplayName -string "EH Web Service" "$AGENT_INFO"
plutil -replace CFBundleName -string "EH Web Service" "$AGENT_INFO"
plutil -insert LSUIElement -bool true "$AGENT_INFO"
codesign --force --sign - "$AGENT"
codesign --force --sign - "$APP_STAGING"

# 6. Create styled DMG with background image and icon positions
ln -s /Applications "$DMG_ROOT/Applications"

BG_PNG="$SCRIPT_DIR/dmg-background.png"
if [[ ! -f "$BG_PNG" && -f "$SCRIPT_DIR/make-dmg-bg.swift" ]]; then
  CLANG_MODULE_CACHE_PATH="$MODULE_CACHE" \
  swift -module-cache-path "$MODULE_CACHE" "$SCRIPT_DIR/make-dmg-bg.swift" "$BG_PNG" >/dev/null
fi
if [[ -f "$BG_PNG" ]]; then
  mkdir -p "$DMG_ROOT/.background"
  cp "$BG_PNG" "$DMG_ROOT/.background/background.png"
fi

RW_DMG="$WORK_TMP/rw.dmg"
DMG_STAGING="$WORK_TMP/$DMG_NAME"
VOL_NAME="EH Web"

hdiutil create \
  -volname "$VOL_NAME" \
  -srcfolder "$DMG_ROOT" \
  -fs HFS+ \
  -size 96m \
  -ov \
  -format UDRW \
  "$RW_DMG" >/dev/null

MOUNT_DIR=""
DEVICE=""
cleanup() {
  if [[ -n "$DEVICE" ]]; then
    hdiutil detach "$DEVICE" >/dev/null 2>&1 || hdiutil detach -force "$DEVICE" >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK_TMP"
}
trap cleanup EXIT

ATTACH_OUT="$(hdiutil attach -readwrite -noverify -noautoopen "$RW_DMG")"
DEVICE="$(echo "$ATTACH_OUT" | awk '/\/Volumes\//{print $1; exit}')"
MOUNT_DIR="$(echo "$ATTACH_OUT" | awk '/\/Volumes\//{sub(/^.*\/Volumes\//, "/Volumes/"); print; exit}')"
MOUNTED_VOL="$(basename "$MOUNT_DIR")"

if [[ ! -d "$MOUNT_DIR" ]]; then
  echo "Failed to resolve mount directory from hdiutil attach output: $ATTACH_OUT" >&2
  exit 1
fi

if [[ -f "$MOUNT_DIR/.background/background.png" ]]; then
  osascript <<APPLESCRIPT
tell application "Finder"
  tell disk "$MOUNTED_VOL"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 860, 520}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 96
    set text size of viewOptions to 13
    set background picture of viewOptions to file ".background:background.png"
    set position of item "$APP_BUNDLE_NAME" of container window to {180, 195}
    set position of item "Applications" of container window to {480, 195}
    update without registering applications
    delay 2
    close
    open
    delay 1
    close
  end tell
end tell
APPLESCRIPT
  for _ in $(seq 1 20); do
    if [[ -s "$MOUNT_DIR/.DS_Store" ]]; then
      break
    fi
    sleep 0.5
  done
  if [[ ! -s "$MOUNT_DIR/.DS_Store" ]]; then
    echo "Error: Finder did not write .DS_Store into $MOUNT_DIR" >&2
    exit 1
  fi
fi

bless --folder "$MOUNT_DIR" --openfolder "$MOUNT_DIR" >/dev/null 2>&1 || true
sync
hdiutil detach "$DEVICE" >/dev/null || hdiutil detach -force "$DEVICE" >/dev/null
DEVICE=""

hdiutil convert \
  "$RW_DMG" \
  -format UDZO \
  -imagekey zlib-level=9 \
  -o "$DMG_STAGING" >/dev/null

mkdir -p "$DIST_DIR"
rm -rf "$DIST_DIR/EH-Web-Darwin-arm.app" "$DMG_OUTPUT"
mv "$DMG_STAGING" "$DMG_OUTPUT"

echo "$DMG_OUTPUT"
