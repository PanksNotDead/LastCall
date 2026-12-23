#!/bin/bash
# Проверка на настоящем VK: сервер и «телефон» в отдельных пространствах имён, оба выходят в интернет.
# Подключаемся несколько раз подряд в каждом режиме: так видно, держится ли связь и переподключается ли клиент.
cd "$(dirname "$0")/.."; BIN=${BIN:-target/release}; W=/tmp/lcr; rm -rf $W; mkdir -p $W
export LASTCALL_DB=$W/s.db LASTCALL_KEY=$(python3 -c 'import os;print(os.urandom(32).hex())')
up=$(ip route show default | awk '{print $5; exit}'); sysctl -qw net.ipv4.ip_forward=1
iptables -t nat -A POSTROUTING -s 10.8.0.0/16 -o $up -j MASQUERADE; iptables -I FORWARD -s 10.8.0.0/16 -j ACCEPT; iptables -I FORWARD -d 10.8.0.0/16 -j ACCEPT
i=1; for n in srv cli; do ip netns add $n; ip -n $n link set lo up; ip link add h$n type veth peer name eth0 netns $n
  ip addr add 10.8.$i.1/24 dev h$n; ip link set h$n up; ip -n $n addr add 10.8.$i.2/24 dev eth0; ip -n $n link set eth0 up; ip -n $n route add default via 10.8.$i.1
  mkdir -p /etc/netns/$n; echo nameserver 1.1.1.1 > /etc/netns/$n/resolv.conf; i=$((i+1)); done
api() { ip netns exec srv python3 tests/api.py "$1"; }
ip netns exec srv env LASTCALL_TRACE=1 $BIN/lastcall-server run > $W/srv.log 2>&1 & sleep 2
api '{"op":"user_add","name":"Тест","free":true}' >/dev/null
for i in $(seq 90); do L=$(api '{"op":"device_link","id":1}' 2>/dev/null | python3 -c 'import json,sys;print(json.load(sys.stdin)["link"])' 2>/dev/null) && break; sleep 2; done
[ -n "$L" ] || { echo "ссылка не появилась"; cat $W/srv.log; exit 1; }
echo "ссылка готова через $((i*2)) с"
bad=0
stacks() { echo "--- потоки сервера"; gdb -p $(pgrep -x lastcall-server) -batch -ex 'thread apply all bt 25' 2>/dev/null | grep -E '^Thread|^#' | grep -v ' in (clone|start_thread|std::sys::pal)' | head -150; echo "--- сокеты сервера"; ip netns exec srv ss -unap | head -40; }
try() { # режим, номер попытки
  ip netns exec cli env LASTCALL_TRACE=1 $BIN/lastcall-cli "$L" $1 > $W/cli.log 2>&1 & p=$!
  for s in $(seq 60); do grep -q '"connected"' $W/cli.log && break; sleep 1; done
  if ! grep -q '"connected"' $W/cli.log; then echo "  ОШИБКА $1 #$2: не подключился за 60 с"; tail -n 8 $W/cli.log; bad=1; [ -z "$dumped" ] && { dumped=1; stacks; }; kill -9 $p; sleep 1; return; fi
  ip netns exec cli ip route replace 1.1.1.1/32 dev lctest0
  n=0; for k in $(seq 30); do timeout 2 ip netns exec cli ping -c1 -W2 1.1.1.1 >/dev/null 2>&1 && n=$((n+1)); sleep 1; done
  v=$(timeout 20 ip netns exec cli curl -s -o /dev/null -w '%{speed_download}' --resolve speed.cloudflare.com:443:104.16.0.0 https://1.1.1.1/cdn-cgi/trace 2>/dev/null)
  [ $n -eq 0 ] && [ -z "$dumped" ] && { dumped=1; stacks; }
  echo "  $1 #$2: подключился за $s с, пинг через туннель $n/30"; [ $n -ge 20 ] || { bad=1; tail -n 8 $W/cli.log; }
  kill $p; sleep 3
}
for m in relay video; do echo "Режим $m"; for k in 1 2; do try $m $k; cp $W/cli.log $W/cli-$m-$k.log; : > $W/mark; echo "===== конец попытки $m $k" >> $W/srv.log; done; done
for f in $W/cli-relay-1.log $W/cli-relay-2.log; do echo "--- $f"; grep -v '"traffic"' $f | cut -c1-400 | head -60; done
echo "--- журнал сервера"; cut -c1-400 $W/srv.log | grep -v '"ping"\|"pong"' | head -150; exit $bad
