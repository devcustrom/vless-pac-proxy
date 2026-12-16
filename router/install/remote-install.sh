#!/bin/sh
# Установка Wireproxy Router на NanoPi/OpenWrt одной командой из GitHub Releases.
set -eu
REPO="devcustrom/vless-pac-proxy"
VERSION="${WIREPROXY_ROUTER_VERSION:-latest}"
ARCH="$(uname -m)"
if [ "$ARCH" != "aarch64" ] && [ "$ARCH" != "arm64" ]; then
  echo "Поддерживается только aarch64/arm64 (сейчас $ARCH)."
  exit 1
fi
if [ "$VERSION" = "latest" ]; then
  URL="https://github.com/${REPO}/releases/latest/download/wireproxy-router-linux-arm64.tar.gz"
else
  URL="https://github.com/${REPO}/releases/download/v${VERSION}/wireproxy-router-linux-arm64.tar.gz"
fi
TMP="$(mktemp -d)"
cleanup() { rm -rf "$TMP"; }
trap cleanup EXIT
echo "Скачиваю Wireproxy Router: $URL"
if command -v curl >/dev/null 2>&1; then
  curl -fsSL "$URL" -o "$TMP/router.tar.gz"
else
  wget -q "$URL" -O "$TMP/router.tar.gz"
fi
tar -xzf "$TMP/router.tar.gz" -C "$TMP"
sh "$TMP/wireproxy-router-linux-arm64/install.sh"
