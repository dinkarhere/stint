#!/usr/bin/env bash
# Builds "Stint.app" (and optionally a .dmg installer) into ./dist. Run on a Mac.
#
#   ./scripts/bundle-macos.sh                   # app for this Mac's CPU
#   ./scripts/bundle-macos.sh --universal       # Apple Silicon + Intel in one app
#   ./scripts/bundle-macos.sh --universal --dmg # ...plus dist/Stint-<version>.dmg
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: macOS app bundles must be built on a Mac." >&2
  exit 1
fi

UNIVERSAL=false
DMG=false
for arg in "$@"; do
  case "$arg" in
    --universal) UNIVERSAL=true ;;
    --dmg) DMG=true ;;
    *) echo "error: unknown option $arg" >&2; exit 2 ;;
  esac
done

cd "$(dirname "$0")/.."
APP_NAME="Stint"
BIN="stint"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
APP="dist/${APP_NAME}.app"

if $UNIVERSAL; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  cargo build --release --locked --target aarch64-apple-darwin
  cargo build --release --locked --target x86_64-apple-darwin
  mkdir -p target/universal
  lipo -create -output "target/universal/${BIN}" \
    "target/aarch64-apple-darwin/release/${BIN}" \
    "target/x86_64-apple-darwin/release/${BIN}"
  BUILT="target/universal/${BIN}"
else
  cargo build --release --locked
  BUILT="target/release/${BIN}"
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BUILT" "$APP/Contents/MacOS/${BIN}"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>${APP_NAME}</string>
  <key>CFBundleDisplayName</key><string>${APP_NAME}</string>
  <key>CFBundleIdentifier</key><string>com.stint.Stint</string>
  <key>CFBundleExecutable</key><string>${BIN}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
</dict>
</plist>
PLIST

# Ad-hoc signature: required for Apple Silicon to launch the binary at all.
# It is not a Developer ID signature, so downloaded copies still need
# right-click > Open the first time (see README).
codesign --force --deep --sign - "$APP"
echo "Built: $APP"

if $DMG; then
  DMG_PATH="dist/${APP_NAME}-${VERSION}.dmg"
  STAGING="$(mktemp -d)"
  trap 'rm -rf "$STAGING"' EXIT
  cp -R "$APP" "$STAGING/"
  ln -s /Applications "$STAGING/Applications"  # drag-to-install target
  rm -f "$DMG_PATH"
  hdiutil create -volname "$APP_NAME" -srcfolder "$STAGING" -ov -format UDZO "$DMG_PATH"
  echo "Built: $DMG_PATH"
else
  echo "Install: cp -R \"$APP\" /Applications/"
fi
