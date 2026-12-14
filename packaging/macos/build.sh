#!/bin/bash
# Builds the macOS app bundle, its update archive and the disk image into dist/.
#   packaging/macos/build.sh
# Universal (Apple Silicon and Intel) when both Rust targets are installed; otherwise the
# machine's own architecture. Signed ad hoc unless MACOS_SIGNING_IDENTITY names a Developer
# ID certificate in the keychain (notarisation is not set up yet).
set -euo pipefail
cd "$(dirname "$0")/../.."
source packaging/app.env
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/rdm-app/Cargo.toml | head -1)
export MACOSX_DEPLOYMENT_TARGET=11.0

targets=()
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  rustup target list --installed | grep -qx "$target" && targets+=("$target")
done
binaries=()
for target in "${targets[@]}"; do
  cargo build --release --locked -p rdm-app --target "$target"
  binaries+=("target/$target/release/rdm")
done
if [ ${#targets[@]} -eq 2 ]; then ARCH=universal; else ARCH=${targets[0]%%-*}; fi

DIST=dist
APP="$DIST/$APP_NAME.app"
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create "${binaries[@]}" -output "$APP/Contents/MacOS/rdm"

# Icon: every size macOS asks for, from the 1024-pixel master.
ICONSET=$(mktemp -d)/AppIcon.iconset
mkdir -p "$ICONSET"
for px in 16 32 128 256 512; do
  sips -z $px $px packaging/icon/icon-1024.png --out "$ICONSET/icon_${px}x${px}.png" >/dev/null
  sips -z $((px * 2)) $((px * 2)) packaging/icon/icon-1024.png --out "$ICONSET/icon_${px}x${px}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>rdm</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST

if [ -n "${MACOS_SIGNING_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$APP"
else
  # Apple Silicon runs no unsigned code; an ad hoc signature is enough to launch.
  codesign --force --sign - "$APP"
fi
codesign --verify --strict "$APP"

# The update archive: the bundle itself, which the app swaps in place of the running one.
UPDATE="$DIST/rdm-$VERSION-macos-$ARCH.app.tar.gz"
tar -C "$DIST" -czf "$UPDATE" "$APP_NAME.app"

# The disk image: the app and a shortcut to Applications to drag it onto.
STAGE=$(mktemp -d)
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
DMG="$DIST/rdm-$VERSION-macos-$ARCH.dmg"
rm -f "$DMG"
hdiutil create -quiet -volname "$APP_NAME" -srcfolder "$STAGE" -fs HFS+ -format UDZO "$DMG"
rm -rf "$STAGE"
echo "$UPDATE"
echo "$DMG"
