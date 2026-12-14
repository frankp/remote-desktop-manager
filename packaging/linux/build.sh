#!/bin/bash
# Builds the Linux packages into $DIST (default dist/): a .deb and an AppImage, for this
# machine's CPU. Run on Debian or Ubuntu with the build packages installed (see
# test/linux/check.sh); the oldest distribution it builds on sets the oldest it runs on.
#   packaging/linux/build.sh
# APPIMAGETOOL may name an appimagetool to use; otherwise the current one is downloaded.
set -euo pipefail
cd "$(dirname "$0")/../.."
source packaging/app.env
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/rdm-app/Cargo.toml | head -1)
ARCH=$(uname -m)
case "$ARCH" in
  x86_64) DEB_ARCH=amd64 ;;
  aarch64) DEB_ARCH=arm64 ;;
  *) echo "unsupported CPU: $ARCH" >&2; exit 1 ;;
esac
DIST=${DIST:-dist}
mkdir -p "$DIST"
TARGET_DIR=${CARGO_TARGET_DIR:-target}

cargo build --release --locked -p rdm-app
BIN="$TARGET_DIR/release/rdm"
WORK=$(mktemp -d)

# Files shared by both packages: the program, its menu entry and icons.
install_tree() {
  local root=$1
  install -Dm755 "$BIN" "$root/usr/bin/rdm"
  strip "$root/usr/bin/rdm"
  install -Dm644 packaging/linux/rdm.desktop "$root/usr/share/applications/rdm.desktop"
  for px in 128 256 512; do
    install -Dm644 "packaging/icon/icon-$px.png" "$root/usr/share/icons/hicolor/${px}x${px}/apps/rdm.png"
  done
}

# ---- .deb ----
DEB_ROOT="$WORK/deb"
install_tree "$DEB_ROOT"
# Dependencies: the packages owning the libraries the program links, plus those GPUI loads
# while running (graphics, windowing), which do not show up as links.
linked=$(ldd "$BIN" | awk '/=> \//{print $3}' | while read -r lib; do
  dpkg -S "$(readlink -f "$lib")" 2>/dev/null || dpkg -S "$lib" 2>/dev/null || true
done | cut -d: -f1 | sort -u)
loaded="libvulkan1 libwayland-client0 libwayland-cursor0 libxkbcommon0 libxkbcommon-x11-0 libx11-xcb1 libxcb1"
# The component library stops at start-up on a system that has fonts but none it knows
# (it probes for DejaVu, Noto and the like); the app's own text uses its bundled fonts.
loaded="$loaded fonts-dejavu-core"
depends=$(printf '%s\n' $linked $loaded | grep -v '^libc6$' | sort -u | paste -sd, - | sed 's/,/, /g')
mkdir -p "$DEB_ROOT/DEBIAN"
cat > "$DEB_ROOT/DEBIAN/control" <<CONTROL
Package: $PACKAGE
Version: $VERSION
Architecture: $DEB_ARCH
Maintainer: $APP_NAME maintainers
Depends: libc6, $depends
Section: net
Priority: optional
Installed-Size: $(du -sk "$DEB_ROOT/usr" | cut -f1)
Description: $SUMMARY
 Saves Remote Desktop connections in a library and opens them in tabs.
CONTROL
DEB="$DIST/${PACKAGE}_${VERSION}_${DEB_ARCH}.deb"
dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB" >/dev/null
echo "$DEB"

# ---- AppImage ----
APPDIR="$WORK/AppDir"
install_tree "$APPDIR"
ln -s usr/bin/rdm "$APPDIR/AppRun"
cp packaging/linux/rdm.desktop "$APPDIR/rdm.desktop"
cp packaging/icon/icon-256.png "$APPDIR/rdm.png"
ln -s rdm.png "$APPDIR/.DirIcon"
TOOL=${APPIMAGETOOL:-}
if [ -z "$TOOL" ]; then
  TOOL="$WORK/appimagetool"
  curl -fsSL -o "$TOOL" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$ARCH.AppImage"
  chmod +x "$TOOL"
fi
APPIMAGE="$DIST/${PACKAGE}-${VERSION}-linux-${ARCH}.AppImage"
# Extract-and-run: containers and CI machines usually have no FUSE.
ARCH=$ARCH "$TOOL" --appimage-extract-and-run --no-appstream "$APPDIR" "$APPIMAGE" >/dev/null
echo "$APPIMAGE"
rm -rf "$WORK"
