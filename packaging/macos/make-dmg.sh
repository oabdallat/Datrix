#!/usr/bin/env bash
# Usage: make-dmg.sh <version> <path to datrix-app binary> <output dir>
# Builds Datrix.app and datrix-<version>-macos-arm64.dmg. Unsigned (see docs/RELEASING.md for signing).
set -euo pipefail
v=$1; bin=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
png=$root/crates/datrix-app/assets/brand/kit/png
work=$(mktemp -d); app=$work/Datrix.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out"
cp "$bin" "$app/Contents/MacOS/Datrix"; chmod +x "$app/Contents/MacOS/Datrix"
cp "$root/LICENSE" "$root/THIRD_PARTY.md" "$app/Contents/Resources/"

set_=$work/Datrix.iconset; mkdir "$set_"
cp "$png/icon-16.png" "$set_/icon_16x16.png";   cp "$png/icon-32.png" "$set_/icon_16x16@2x.png"
cp "$png/icon-32.png" "$set_/icon_32x32.png";   cp "$png/icon-64.png" "$set_/icon_32x32@2x.png"
cp "$png/icon-128.png" "$set_/icon_128x128.png"; cp "$png/icon-256.png" "$set_/icon_128x128@2x.png"
cp "$png/icon-256.png" "$set_/icon_256x256.png"; cp "$png/icon-512.png" "$set_/icon_256x256@2x.png"
cp "$png/icon-512.png" "$set_/icon_512x512.png"
iconutil -c icns "$set_" -o "$app/Contents/Resources/Datrix.icns"

cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Datrix</string>
  <key>CFBundleDisplayName</key><string>Datrix</string>
  <key>CFBundleIdentifier</key><string>dev.datrix.app</string>
  <key>CFBundleExecutable</key><string>Datrix</string>
  <key>CFBundleIconFile</key><string>Datrix</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$v</string>
  <key>CFBundleVersion</key><string>$v</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
P

# Drag-to-Applications layout.
stage=$work/dmg; mkdir "$stage"; cp -R "$app" "$stage/"; ln -s /Applications "$stage/Applications"
hdiutil create -volname "Datrix $v" -srcfolder "$stage" -ov -format UDZO "$out/datrix-$v-macos-arm64.dmg"
