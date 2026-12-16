#!/usr/bin/env bash
set -euo pipefail
if [ "$#" -lt 3 ]; then
  echo "usage: $0 <version> <binary> <outdir>" >&2
  exit 2
fi
VERSION="$1"
BIN="$2"
OUT="$3"
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT"

NAME="wireproxy-router-linux-arm64"
DIST="$WORK/$NAME"
mkdir -p "$DIST"
cp "$BIN" "$DIST/wireproxy-router"
chmod 755 "$DIST/wireproxy-router"
cp "$HERE/wireproxy-router.init" "$DIST/wireproxy-router.init"
cp "$HERE/install.sh" "$DIST/install.sh"
cp "$HERE/uninstall.sh" "$DIST/uninstall.sh"
chmod 755 "$DIST/wireproxy-router.init" "$DIST/install.sh" "$DIST/uninstall.sh"
tar -czf "$OUT/wireproxy-router-linux-arm64.tar.gz" --mode="u+rwx,go+rx" -C "$WORK" "$NAME"
cp "$HERE/remote-install.sh" "$OUT/wireproxy-router-install.sh"
chmod 755 "$OUT/wireproxy-router-install.sh"

IPK="$WORK/ipk"
mkdir -p "$IPK/control" "$IPK/data/usr/bin" "$IPK/data/etc/init.d" "$IPK/data/opt/wireproxy-router"
cp "$BIN" "$IPK/data/usr/bin/wireproxy-router"
chmod 755 "$IPK/data/usr/bin/wireproxy-router"
cp "$HERE/wireproxy-router.init" "$IPK/data/etc/init.d/wireproxy-router"
chmod 755 "$IPK/data/etc/init.d/wireproxy-router"
cp "$HERE/postinst" "$IPK/control/postinst"
cp "$HERE/prerm" "$IPK/control/prerm"
chmod 755 "$IPK/control/postinst" "$IPK/control/prerm"
SIZE="$(stat -c%s "$BIN")"
cat > "$IPK/control/control" <<EOF
Package: wireproxy-router
Version: ${VERSION}
Depends: libc
Source: https://github.com/devcustrom/vless-pac-proxy
SourceName: wireproxy-router
License: MIT
Section: net
Maintainer: devcustrom
Architecture: aarch64_generic
Installed-Size: ${SIZE}
Description: Wireproxy Router — LAN gateway, transparent VPN/DPI and Telegram proxy with web panel.
EOF
tar -czf "$IPK/control.tar.gz" --mode="u+rwx,go+rx" -C "$IPK/control" ./control ./postinst ./prerm
tar -czf "$IPK/data.tar.gz" --mode="u+rwx,go+rx" -C "$IPK/data" ./usr ./etc ./opt
printf '2.0\n' > "$IPK/debian-binary"
rm -f "$OUT/wireproxy-router_${VERSION}_aarch64_generic.ipk"
tar -czf "$OUT/wireproxy-router_${VERSION}_aarch64_generic.ipk" -C "$IPK" \
  ./debian-binary ./data.tar.gz ./control.tar.gz
ls -lh "$OUT"/wireproxy-router*
