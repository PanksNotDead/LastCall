#!/bin/bash
# Сквозная проверка: настоящий сервер и клиент, стенд вместо VK. Нужны root, iptables, iperf3.
cd "$(dirname "$0")/.."; export BIN=${BIN:-target/release} STAND=${STAND:-/tmp/stand} W=/tmp/lc
export LASTCALL_DB=$W/s.db LASTCALL_RAPI=http://10.9.0.1:8080 LASTCALL_FB=http://10.9.0.1:8080 LASTCALL_VKAPI=http://10.9.0.1:8080
unset HTTPS_PROXY HTTP_PROXY https_proxy http_proxy
export LASTCALL_KEY=$(python3 -c 'import os;print(os.urandom(32).hex())')
bad=0; ok() { echo "  + $1"; }; no() { echo "  ОШИБКА $1"; bad=1; tail -n 12 $W/cli.log; tail -n 5 $W/srv.log; }
api() { ip netns exec srv python3 tests/api.py "$1"; }
link() { for i in $(seq 40); do api '{"op":"device_link","id":1}' 2>/dev/null | python3 -c 'import json,sys;print(json.load(sys.stdin)["link"])' 2>/dev/null && return; sleep 1; done; }
start() { STAND_ARGS=$1 tests/net.sh up; api '{"op":"user_add","name":"Тест","free":true}' >/dev/null; L=$(link); }
cli() { ip netns exec cli $BIN/lastcall-cli "$L" $1 > $W/cli.log 2>&1 & for i in $(seq ${2:-30}); do grep -q '"connected"' $W/cli.log && break; sleep 1; done; sleep 0.5; ip netns exec cli ip route replace 198.51.100.0/24 dev lctest0 2>/dev/null; }
alive() { for i in $(seq ${1:-60}); do timeout 1 ip netns exec cli ping -c1 -W1 198.51.100.1 >/dev/null 2>&1 && return 0; done; return 1; }
speed() { timeout 25 ip netns exec cli iperf3 -c 198.51.100.1 --connect-timeout 3000 $1 -t 10 -O 4 --json | python3 -c 'import json,sys;print(int(json.load(sys.stdin)["end"]["sum_received"]["bits_per_second"]/1e6))'; }
fast() { v=$(speed "$2"); [ "${v:-0}" -ge $3 ] && ok "$1: $v Мбит/с" || no "$1: ${v:-нет} Мбит/с, ожидалось от $3"; }
echo "Режим В"; start; cli relay; alive 5 && ok "связь" || no "связь"
[ "$(ip netns exec cli curl -s -m 2 -o /dev/null -w '%{http_code}' http://10.9.1.2/ --interface eth0)" = 000 ] && ok "напрямую сервер недоступен"
fast "вниз" -R ${MIN_RELAY:-20}; fast "вверх" "" ${MIN_RELAY:-20}
pkill -9 -x lastcall-server; sleep 2; ip netns exec srv $BIN/lastcall-server run >> $W/srv.log 2>&1 & 
sleep 3; alive && ok "перезапуск сервера" || no "перезапуск сервера"
ip netns exec cli curl -s http://10.9.0.1:8080/forget; sleep 30; [ "$(link)" != "$L" ] && alive 20 && ok "VK закрыл звонки: созданы новые" || no "новые звонки"
api '{"op":"user_edit","id":1,"blocked":true}' >/dev/null; for i in $(seq 60); do grep -q denied $W/cli.log && break; sleep 1; done; grep -q denied $W/cli.log && ok "блокировка отключает за $i с" || no "блокировка"
echo "Обновление через туннель"; pkill -x lastcall-cli; start
mkdir -p $W/apps; head -c 2500000 /dev/urandom > $W/apps/windows; printf '9.9.9\nLastCall.exe\nfileid\n' > $W/apps/windows.txt
pkill -9 -x lastcall-server; sleep 2; ip netns exec srv $BIN/lastcall-server run >> $W/srv.log 2>&1 & sleep 3
LASTCALL_DOWNLOAD=windows:$W/got.bin cli relay; for i in $(seq 90); do grep -q '"downloaded"\|"downloadfailed"' $W/cli.log && break; sleep 1; done
grep -q '"version":"9.9.9"' $W/cli.log && ok "версия в приветствии" || no "версия в приветствии"
cmp -s $W/apps/windows $W/got.bin && ok "файл 2,5 МБ скачан за ${i} с" || { no "файл не скачан"; grep -i download $W/cli.log | tail -3; }
pkill -x lastcall-cli; sleep 1
echo "Режим Б"; start; cli video; alive 5 && ok "связь" || no "связь"; fast "вниз" -R ${MIN_VIDEO:-9}; fast "вверх" "" ${MIN_VIDEO:-9}
echo "VK запретил соединять ретрансляторы"; start -no-relay; cli auto 60; alive 5 && grep -q '"mode":"video"' $W/cli.log && ok "сам перешёл на видео" || no "переход на видео"
echo "VK закрыл гостевой вход"; STAND_ARGS=-no-guests tests/net.sh up; api '{"op":"user_add","name":"Тест","free":true}' >/dev/null; sleep 4
api '{"op":"device_link","id":1}' 2>&1 | grep -q 'создаётся' && ok "без аккаунта звонки не создаются" || no "без аккаунта"
api '{"op":"vk_login","token":"чужой","uid":5}' 2>&1 | grep -q 'ОШИБКА' && ok "неверный вход отклонён" || no "неверный вход"
api '{"op":"vk_login","token":"vktok-5","uid":5}' | grep -q 'Иван Тестов' && ok "владелец вошёл в VK" || no "вход владельца"
L=$(link); echo "$L" | cut -c12- | base64 -d 2>/dev/null | grep -q '"vk:' && ok "звонки созданы аккаунтом" || no "звонки аккаунтом"
cli relay 12; grep -q '"code":"need_vk"' $W/cli.log && ok "клиент без входа в VK получает понятный отказ" || no "отказ без входа"; pkill -9 lastcall-cli; sleep 0.5
export LASTCALL_VK_TOKEN=vktok-9:9; cli relay; alive 5 && ok "клиент вошёл своим VK: режим В" || no "режим В аккаунтом"; fast "вниз" -R ${MIN_RELAY:-20}; pkill -9 lastcall-cli; sleep 0.5
cli video; alive 5 && ok "режим Б аккаунтом" || no "режим Б аккаунтом"; unset LASTCALL_VK_TOKEN
tests/net.sh down; exit $bad
