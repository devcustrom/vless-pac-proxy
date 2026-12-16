#!/bin/sh
set -eu
DIR="$(cd "$(dirname "$0")" && pwd)"
if [ "$(id -u)" != "0" ]; then
  echo "Запустите установщик от root (ssh root@192.168.2.1)."
  exit 1
fi
ARCH="$(uname -m)"
if [ "$ARCH" != "aarch64" ] && [ "$ARCH" != "arm64" ]; then
  echo "Поддерживается только aarch64/arm64 (сейчас $ARCH)."
  exit 1
fi
mkdir -p /opt/wireproxy-router
chmod 700 /opt/wireproxy-router 2>/dev/null || true
/etc/init.d/wireproxy-router stop 2>/dev/null || true
rm -f /usr/bin/wireproxy-router
cp "$DIR/wireproxy-router" /usr/bin/wireproxy-router
chmod 755 /usr/bin/wireproxy-router
cp "$DIR/wireproxy-router.init" /etc/init.d/wireproxy-router
chmod 755 /etc/init.d/wireproxy-router
/etc/init.d/wireproxy-router enable 2>/dev/null || true
/etc/init.d/wireproxy-router start 2>/dev/null || true
sleep 2
TOKEN="$(cat /opt/wireproxy-router/panel-token 2>/dev/null || true)"
LAN_IP="$(uci -q get network.lan.ipaddr 2>/dev/null | cut -d/ -f1)"
[ -n "$LAN_IP" ] || LAN_IP="192.168.2.1"
echo ""
echo "Wireproxy Router установлен."
echo "Панель: http://${LAN_IP}:8787/?token=${TOKEN}"
echo "Токен также в /opt/wireproxy-router/panel-token"
