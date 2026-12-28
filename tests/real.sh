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
# Напрямую из «телефона» до проверочных адресов нельзя: дойти можно только через туннель.
CF=$(getent ahostsv4 speed.cloudflare.com | awk '{print $1; exit}')
ip netns exec cli iptables -I OUTPUT -o eth0 -d 1.1.1.1 -j DROP; ip netns exec cli iptables -I OUTPUT -o eth0 -d $CF -j DROP
api() { ip netns exec srv python3 tests/api.py "$1"; }
mkdir -p $W/apps; head -c 3000000 /dev/urandom > $W/apps/windows; printf '9.9.9\nLastCall.exe\nid\n' > $W/apps/windows.txt
ip netns exec srv env LASTCALL_TRACE=1 $BIN/lastcall-server run > $W/srv.log 2>&1 & sleep 2
api '{"op":"user_add","name":"Тест","free":true}' >/dev/null
for i in $(seq 90); do L=$(api '{"op":"device_link","id":1}' 2>/dev/null | python3 -c 'import json,sys;print(json.load(sys.stdin)["link"])' 2>/dev/null) && break; sleep 2; done
[ -n "$L" ] || { echo "ссылка не появилась"; cat $W/srv.log; exit 1; }
echo "ссылка готова через $((i*2)) с"
bad=0
stacks() { echo "--- потоки сервера"; gdb -p $(pgrep -x lastcall-server) -batch -ex 'thread apply all bt 25' 2>/dev/null | grep -E '^Thread|^#' | grep -v ' in (clone|start_thread|std::sys::pal)' | head -150; echo "--- сокеты сервера"; ip netns exec srv ss -unap | head -40; }
try() { # режим, номер попытки
  ip netns exec cli env ${DL:+LASTCALL_DOWNLOAD=windows:$W/got.bin} LASTCALL_TRACE=1 VERBOSE=1 RUST_LOG=${RUST_LOG:-warn} $BIN/lastcall-cli "$L" $1 > $W/cli.log 2>&1 & p=$!
  for s in $(seq 60); do grep -q '"connected"' $W/cli.log && break; sleep 1; done
  if ! grep -q '"connected"' $W/cli.log; then echo "  ОШИБКА $1 #$2: не подключился за 60 с"; tail -n 8 $W/cli.log; bad=1; [ -z "$dumped" ] && { dumped=1; stacks; }; kill -9 $p; sleep 1; return; fi
  for s2 in $(seq 20); do ip netns exec cli ip link show lctest0 >/dev/null 2>&1 && break; sleep 0.5; done
  ip netns exec cli ip route replace 1.1.1.1/32 dev lctest0 || echo "  нет интерфейса lctest0"
  ip netns exec cli ip route replace $CF/32 dev lctest0
  [ -n "$TMTU" ] && ip netns exec cli ip link set lctest0 mtu $TMTU
  # ICMP с машин GitHub наружу не ходит, поэтому проверяем по TCP: запросы к Cloudflare и скорость.
  n=0; for k in $(seq 10); do ip netns exec cli curl -s -m 5 -o /dev/null https://1.1.1.1/cdn-cgi/trace && n=$((n+1)); done
  dn=$(ip netns exec cli curl -s -m 25 -o /dev/null -w '%{speed_download}' --resolve speed.cloudflare.com:443:$CF "https://speed.cloudflare.com/__down?bytes=40000000" | awk '{printf "%.1f", $1*8/1e6}')
  upf=$W/up.bin; [ -f $upf ] || head -c 15000000 /dev/urandom > $upf
  upv=$(ip netns exec cli curl -s -m 25 -o /dev/null -w '%{speed_upload}' --resolve speed.cloudflare.com:443:$CF -T $upf "https://speed.cloudflare.com/__up" | awk '{printf "%.1f", $1*8/1e6}')
  echo "  $1 #$2: подключился за $s с, запросов через туннель $n/10, вниз $dn Мбит/с, вверх $upv Мбит/с"; [ $n -ge 8 ] || { bad=1; tail -n 8 $W/cli.log; }
  if [ -n "$DL" ]; then for k in $(seq 120); do grep -q '"downloaded"\|"downloadfailed"' $W/cli.log && break; sleep 1; done; cmp -s $W/apps/windows $W/got.bin && echo "  обновление 3 МБ скачано через VK за $k с" || { echo "  ОШИБКА обновление не скачалось"; grep -i download $W/cli.log | tail -2; bad=1; }; fi
  if [ -n "$LONG" ]; then sleep $LONG; n=0; for k in $(seq 10); do ip netns exec cli curl -s -m 5 -o /dev/null https://1.1.1.1/cdn-cgi/trace && n=$((n+1)); done; echo "  через $LONG с: запросов $n/10"; [ $n -ge 8 ] || bad=1; fi
  if [ -n "$KILL9" ]; then kill -9 $p; else kill $p; fi; sleep 4
}
mark() { cp $W/cli.log $W/cli-$1.log; echo "===== конец: $1" >> $W/srv.log; }
case ${PLAN:-all} in
  video) echo "Режим video"; try video 1; mark v1; try video 2; mark v2; show="v1";;
  relay) echo "Режим relay"; LONG=150 try relay 1; mark r1; KILL9=1 try relay 2; mark r2; try relay 3; mark r3; show="r1";;
  auto) echo "Авто"; DL=1 try auto 1; mark a1; KILL9=1 try auto 2; mark a2; try auto 3; mark a3; try video 4; mark v4; try auto 5; mark a5; show="v4";;
  *) echo "Режим relay: два подключения подряд"; try relay 1; mark r1; try relay 2; mark r2
     echo "Режим video"; try video 1; mark v1; try video 2; mark v2
     echo "Режим relay: клиент убит без выхода, сразу новое подключение"; KILL9=1 try relay 3; mark r3; try relay 4; mark r4; show="r1 v1 r4";;
esac
for f in $show; do echo "--- клиент $f"; grep -v '"traffic"\|^<<\|^>>' $W/cli-$f.log | cut -c1-400 | head -${SHOW:-40}; grep '"traffic"' $W/cli-$f.log | tail -3; done
echo "--- журнал сервера"; cut -c1-300 $W/srv.log | grep -E '=====|transmitted|topology|hungup|participant-joined|"connection"|ретрансл|звонок|DTLS|видео' | head -200; exit $bad
