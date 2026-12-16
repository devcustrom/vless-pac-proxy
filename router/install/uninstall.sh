#!/bin/sh
set -eu
if [ "$(id -u)" != "0" ]; then
  echo "Запустите от root."
  exit 1
fi
/etc/init.d/wireproxy-router stop 2>/dev/null || true
/etc/init.d/wireproxy-router disable 2>/dev/null || true
rm -f /usr/bin/wireproxy-router /etc/init.d/wireproxy-router
if [ "${1:-}" = "--purge" ]; then
  rm -rf /opt/wireproxy-router
  echo "Wireproxy Router удалён вместе с данными."
else
  echo "Wireproxy Router удалён. Данные и настройки оставлены в /opt/wireproxy-router."
  echo "Для полного удаления: $0 --purge"
fi
