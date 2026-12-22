#!/bin/bash
# Сеть для сквозной проверки: «VK», сервер и телефон в отдельных пространствах имён.
# Телефону разрешён только адрес «VK»: если данные идут, значит, они идут через звонок.
set -e
BIN=${BIN:-target/release}; STAND=${STAND:-/tmp/stand}; W=${W:-/tmp/lc}; NET=${NET:-}
unset HTTPS_PROXY HTTP_PROXY https_proxy http_proxy ALL_PROXY all_proxy
export LASTCALL_RAPI=http://10.9.0.1:8080 LASTCALL_FB=http://10.9.0.1:8080 LASTCALL_VKAPI=http://10.9.0.1:8080 LASTCALL_DB=$W/s.db
down() { for n in vk srv cli; do ip netns pids $n 2>/dev/null | xargs -r kill -9 2>/dev/null || true; ip netns del $n 2>/dev/null || true; done; }
up() {
  down; rm -rf "$W"; mkdir -p "$W"
  for n in vk srv cli; do ip netns add $n; ip -n $n link set lo up; done
  ip -n vk addr add 10.9.0.1/32 dev lo; ip -n vk addr add 198.51.100.1/32 dev lo
  i=1; for n in srv cli; do
    ip link add v$n netns vk type veth peer name eth0 netns $n
    ip -n vk addr add 10.9.$i.1/24 dev v$n; ip -n vk link set v$n up
    ip -n $n addr add 10.9.$i.2/24 dev eth0; ip -n $n link set eth0 up; ip -n $n route add default via 10.9.$i.1
    i=$((i+1)); done
  ip netns exec vk sysctl -qw net.ipv4.ip_forward=1
  ip netns exec vk iptables -I INPUT -i vcli ! -d 10.9.0.1 -j DROP
  ip netns exec vk iptables -I FORWARD -i vcli -j DROP
  ip netns exec vk $STAND -ip 10.9.0.1 $STAND_ARGS > $W/vk.log 2>&1 &
  ip netns exec vk iperf3 -s -B 198.51.100.1 > /dev/null 2>&1 &
  sleep 0.7
  ip netns exec srv $BIN/lastcall-server run > $W/srv.log 2>&1 &
  sleep 1
}
case $1 in up) up;; down) down;; esac
