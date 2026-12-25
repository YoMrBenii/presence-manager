#!/bin/bash
# Builds dist/Presence Manager.app for Apple Silicon and Intel, and a DMG with it. Run on a Mac.
set -euo pipefail
cd "$(dirname "$0")/.."

export MACOSX_DEPLOYMENT_TARGET=11.0
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="dist/Presence Manager.app"

rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin

rm -rf dist
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist/icon.iconset
lipo -create -output "$app/Contents/MacOS/presence-manager" \
  target/aarch64-apple-darwin/release/presence-manager \
  target/x86_64-apple-darwin/release/presence-manager

for size in 16 32 128 256 512; do
  sips -z $size $size assets/icon.png --out "dist/icon.iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double assets/icon.png --out "dist/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns dist/icon.iconset -o "$app/Contents/Resources/icon.icns"
rm -r dist/icon.iconset

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Presence Manager</string>
  <key>CFBundleDisplayName</key><string>Presence Manager</string>
  <key>CFBundleIdentifier</key><string>app.presence-manager</string>
  <key>CFBundleExecutable</key><string>presence-manager</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

# Signed without an Apple developer account, which Apple Silicon needs at the least.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
lipo "$app/Contents/MacOS/presence-manager" -verify_arch arm64 x86_64

mkdir dist/dmg
cp -R "$app" dist/dmg/
ln -s /Applications dist/dmg/Applications
# hdiutil sometimes fails with "Resource busy" on build servers, trying again helps.
for try in 1 2 3 4 5; do
  hdiutil create -ov -volname "Presence Manager" -srcfolder dist/dmg -format UDZO \
    "dist/Presence-Manager-$version.dmg" && break
  [ $try = 5 ] && exit 1
  sleep 5
done
hdiutil verify -quiet "dist/Presence-Manager-$version.dmg"
rm -r dist/dmg
echo "Built $app and dist/Presence-Manager-$version.dmg"
