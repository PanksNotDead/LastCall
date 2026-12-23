#!/bin/bash
# Проверка на настоящем VK: сервер и «телефон» в отдельных пространствах имён, оба выходят в интернет.
# Подключаемся несколько раз подряд в каждом режиме: так видно, держится ли связь и переподключается ли клиент.
cd "$(dirname "$0")/.."; BIN=${BIN:-target/release}; W=/tmp/lcr; rm -rf $W; mkdir -p $W
export LASTCALL_DB=$W/s.db LASTCALL_KEY=$(python3 -c 'import os;print(os.urandom(32).hex())')
up=$(ip route show default | awk '{print $5; exit}'); sysctl -qw net.ipv4.ip_forward=1
iptables -t nat -A POSTROUTING -s 10.8.0.0/16 -o $up -j MASQUERADE; iptables -I FORWARD -s 10.8.0.0/16 -j ACCEPT; iptables -I FORWARD -d 10.8.0.0/16 -j ACCEPT
i=1; for n in srv cli; do ip netns add $n; ip -n $n link set lo up; ip link add h$n type veth peer name eth0 netns $n
  ip addr add 10.8.$i.1/24 dev h$n; ip link set h$n up; ip -n $n addr add 10.8.$i.2/24 dev eth0; ip -n $n link set eth0 up; ip -n $n route add default via 10.8.$i.1
  mkdir -p /etc/netns/$n; echo nameserver 8.8.8.8 > /etc/netns/$n/resolv.conf; i=$((i+1)); done
# Напрямую из «телефона» до 1.1.1.1 нельзя: пинг может пройти только через туннель.
ip netns exec cli iptables -I OUTPUT -o eth0 -d 1.1.1.1 -j DROP
api() { ip netns exec srv python3 tests/api.py "$1"; }
ip netns exec srv env LASTCALL_TRACE=1 $BIN/lastcall-server run > $W/srv.log 2>&1 & sleep 2
api '{"op":"user_add","name":"Тест","free":true}' >/dev/null
for i in $(seq 90); do L=$(api '{"op":"device_link","id":1}' 2>/dev/null | python3 -c 'import json,sys;print(json.load(sys.stdin)["link"])' 2>/dev/null) && break; sleep 2; done
[ -n "$L" ] || { echo "ссылка не появилась"; cat $W/srv.log; exit 1; }
echo "ссылка готова через $((i*2)) с"
bad=0
stacks() { echo "--- потоки сервера"; gdb -p $(pgrep -x lastcall-server) -batch -ex 'thread apply all bt 25' 2>/dev/null | grep -E '^Thread|^#' | grep -v ' in (clone|start_thread|std::sys::pal)' | head -150; echo "--- сокеты сервера"; ip netns exec srv ss -unap | head -40; }
try() { # режим, номер попытки
  ip netns exec cli env LASTCALL_TRACE=1 VERBOSE=1 RUST_LOG=${RUST_LOG:-warn} $BIN/lastcall-cli "$L" $1 > $W/cli.log 2>&1 & p=$!
  for s in $(seq 60); do grep -q '"connected"' $W/cli.log && break; sleep 1; done
  if ! grep -q '"connected"' $W/cli.log; then echo "  ОШИБКА $1 #$2: не подключился за 60 с"; tail -n 8 $W/cli.log; bad=1; [ -z "$dumped" ] && { dumped=1; stacks; }; kill -9 $p; sleep 1; return; fi
  for s2 in $(seq 20); do ip netns exec cli ip link show lctest0 >/dev/null 2>&1 && break; sleep 0.5; done
  ip netns exec cli ip route replace 1.1.1.1/32 dev lctest0 || echo "  нет интерфейса lctest0"
  ip netns exec cli timeout 12 tcpdump -l -n -c 12 -i lctest0 > $W/tc-cli.txt 2>&1 &
  ip netns exec srv timeout 12 tcpdump -l -n -c 12 -i lc0 > $W/tc-lc0.txt 2>&1 &
  ip netns exec srv timeout 12 tcpdump -l -n -c 12 -i eth0 icmp > $W/tc-eth.txt 2>&1 &
  n=0; for k in $(seq 30); do timeout 2 ip netns exec cli ping -c1 -W2 1.1.1.1 >/dev/null 2>&1 && n=$((n+1)); sleep 1; done
  v=$(timeout 20 ip netns exec cli curl -s -o /dev/null -w '%{speed_download}' --resolve speed.cloudflare.com:443:104.16.0.0 https://1.1.1.1/cdn-cgi/trace 2>/dev/null)
  [ $n -eq 0 ] && [ -z "$dumped" ] && { dumped=1; stacks; }
  for t in cli lc0 eth; do echo "  tcpdump $t:"; sed 's/^/    /' $W/tc-$t.txt | head -8; done
  ip netns exec cli ip addr show lctest0 | sed 's/^/    /'; ip netns exec cli ip route | sed 's/^/    /'
  echo "  $1 #$2: подключился за $s с, пинг через туннель $n/30"; [ $n -ge 20 ] || { bad=1; tail -n 8 $W/cli.log; }
  if [ -n "$KILL9" ]; then kill -9 $p; else kill $p; fi; sleep 4
}
mark() { cp $W/cli.log $W/cli-$1.log; echo "===== конец: $1" >> $W/srv.log; }
case ${PLAN:-all} in
  video) echo "Режим video"; try video 1; mark v1; try video 2; mark v2; show="v1";;
  relay) echo "Режим relay"; try relay 1; mark r1; try relay 2; mark r2; show="r1 r2";;
  *) echo "Режим relay: два подключения подряд"; try relay 1; mark r1; try relay 2; mark r2
     echo "Режим video"; try video 1; mark v1; try video 2; mark v2
     echo "Режим relay: клиент убит без выхода, сразу новое подключение"; KILL9=1 try relay 3; mark r3; try relay 4; mark r4; show="r1 v1 r4";;
esac
for f in $show; do echo "--- клиент $f"; grep -v '"traffic"\|^<<\|^>>' $W/cli-$f.log | cut -c1-400 | head -${SHOW:-40}; grep '"traffic"' $W/cli-$f.log | tail -3; done
echo "--- журнал сервера"; cut -c1-300 $W/srv.log | grep -E '=====|transmitted|topology|hungup|participant-joined|"connection"|ретрансл|звонок|DTLS|видео' | head -200; exit $bad
