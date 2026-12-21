#!/bin/sh
# Ставит или обновляет сервер LastCall. Запуск от root: sh install.sh <файл сервера> <адрес этого сервера>
set -eu
BIN=$1; HOST=$2
fail() { echo "ОШИБКА: $1" >&2; exit 1; }
[ "$(id -u)" = 0 ] || fail "нужны права root"
[ "$(uname -m)" = x86_64 ] || fail "нужен сервер x86_64, а здесь $(uname -m)"
[ -d /run/systemd/system ] || fail "нужна система с systemd: Debian 11+ или Ubuntu 20.04+"
[ -c /dev/net/tun ] || modprobe tun 2>/dev/null || true
[ -c /dev/net/tun ] || fail "на этом VPS выключен TUN. Включите его в панели хостинга"
if ! command -v iptables >/dev/null || ! command -v ip >/dev/null; then
  echo "Ставлю iptables и iproute2"
  apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq iptables iproute2 >/dev/null || fail "не удалось поставить iptables"
fi
if [ "$(awk '/MemTotal/{print int($2/1024)}' /proc/meminfo)" -lt 400 ]; then fail "нужно хотя бы 512 МБ памяти"; fi
install -m 755 "$BIN" /usr/local/bin/lastcall-server.new
/usr/local/bin/lastcall-server.new 2>&1 | grep -q probe || fail "файл сервера не запускается"
[ -f /usr/local/bin/lastcall-server ] && cp /usr/local/bin/lastcall-server /usr/local/bin/lastcall-server.old
mv /usr/local/bin/lastcall-server.new /usr/local/bin/lastcall-server
mkdir -p /var/lib/lastcall && chmod 700 /var/lib/lastcall
cat > /etc/systemd/system/lastcall.service <<'U'
[Unit]
Description=LastCall
After=network-online.target
Wants=network-online.target
[Service]
ExecStart=/usr/local/bin/lastcall-server run
Restart=always
RestartSec=3
MemoryMax=400M
LimitNOFILE=20000
NoNewPrivileges=yes
ProtectHome=yes
PrivateTmp=yes
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW CAP_SYS_ADMIN CAP_DAC_OVERRIDE
[Install]
WantedBy=multi-user.target
U
# Копия базы раз в сутки, хранится неделя.
cat > /etc/systemd/system/lastcall-backup.service <<'U'
[Service]
Type=oneshot
ExecStart=/usr/local/bin/lastcall-server backup
ExecStart=/usr/bin/find /var/lib/lastcall -name "backup-*.db" -mtime +7 -delete
U
cat > /etc/systemd/system/lastcall-backup.timer <<'U'
[Timer]
OnCalendar=daily
Persistent=true
[Install]
WantedBy=timers.target
U
LINK=$(/usr/local/bin/lastcall-server admin-link "$HOST")
PORT=$(/usr/local/bin/lastcall-server api-port)
if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then ufw allow "$PORT/tcp" >/dev/null; fi
systemctl daemon-reload
systemctl enable -q lastcall lastcall-backup.timer
systemctl restart lastcall lastcall-backup.timer
sleep 3
if ! systemctl is-active -q lastcall; then
  journalctl -u lastcall -n 15 --no-pager >&2
  if [ -f /usr/local/bin/lastcall-server.old ]; then mv /usr/local/bin/lastcall-server.old /usr/local/bin/lastcall-server; systemctl restart lastcall; fail "новая версия не запустилась, вернул прежнюю"; fi
  fail "сервер не запустился"
fi
echo "Готово. Сервер работает."
echo "$LINK"
