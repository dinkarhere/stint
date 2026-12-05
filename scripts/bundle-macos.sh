#!/usr/bin/env bash
# Builds "Hours Tracker.app" into ./dist. Run on a Mac.
#
#   ./scripts/bundle-macos.sh             # for this Mac's CPU
#   ./scripts/bundle-macos.sh --universal # Apple Silicon + Intel in one app
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: macOS app bundles must be built on a Mac." >&2
  exit 1
fi

cd "$(dirname "$0")/.."
APP_NAME="Hours Tracker"
BIN="hours-tracker"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
APP="dist/${APP_NAME}.app"

if [[ "${1:-}" == "--universal" ]]; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  cargo build --release --target aarch64-apple-darwin
  cargo build --release --target x86_64-apple-darwin
  mkdir -p target/universal
  lipo -create -output "target/universal/${BIN}" \
    "target/aarch64-apple-darwin/release/${BIN}" \
    "target/x86_64-apple-darwin/release/${BIN}"
  BUILT="target/universal/${BIN}"
else
  cargo build --release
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
  <key>CFBundleIdentifier</key><string>com.hours-tracker.app</string>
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

# Ad-hoc signature so Gatekeeper on Apple Silicon will launch a locally built app.
codesign --force --deep --sign - "$APP"

echo "Built: $APP"
echo "Install: cp -R \"$APP\" /Applications/"
