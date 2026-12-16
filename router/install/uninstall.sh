#!/bin/sh
set -eu
if [ "$(id -u)" != "0" ]; then
  echo "Запустите от root."
  exit 1
fi
/etc/init.d/wireproxy-router stop 2>/dev/null || true
/etc/init.d/wireproxy-router disable 2>/dev/null || true
if command -v uci >/dev/null 2>&1 && uci -q get dhcp.@dnsmasq[0].addnhosts 2>/dev/null | grep -q '/opt/wireproxy-router/dnsmasq-hosts'; then
  uci -q del_list dhcp.@dnsmasq[0].addnhosts='/opt/wireproxy-router/dnsmasq-hosts' 2>/dev/null || true
  uci -q commit dhcp 2>/dev/null || true
  /etc/init.d/dnsmasq reload 2>/dev/null || true
fi
rm -f /usr/bin/wireproxy-router /etc/init.d/wireproxy-router
if [ "${1:-}" = "--purge" ]; then
  rm -rf /opt/wireproxy-router
  echo "Wireproxy Router удалён вместе с данными."
else
  echo "Wireproxy Router удалён. Данные и настройки оставлены в /opt/wireproxy-router."
  echo "Для полного удаления: $0 --purge"
fi
