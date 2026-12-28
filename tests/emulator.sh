#!/bin/bash
# В эмуляторе: приложение владельца показывает настоящий сервер, приложение клиента подключается через стенд.
set -x; export LC_ALL=C.UTF-8; cd "$(dirname "$0")/.."; mkdir -p shots; IP=$(ip route get 1.1.1.1 | awk '{for(i=1;i<NF;i++)if($i=="src")print $(i+1)}'); D=/tmp/emu; rm -rf $D; mkdir -p $D
export BIN=$PWD/bin LASTCALL_DB=$D/s.db LASTCALL_RAPI=http://$IP:8080 LASTCALL_FB=http://$IP:8080
shot() { sleep ${2:-2}; calm; adb exec-out screencap -p > shots/$1.png; }
text() { adb shell uiautomator dump /sdcard/u.xml >/dev/null; adb shell cat /sdcard/u.xml; }
at() { text | python3 -c 'import re,sys;s=sys.stdin.read();m=re.search(r"(?:text|content-desc)=\"%s[^>]*bounds=\"\[(\d+),(\d+)\]\[(\d+),(\d+)\]" % re.escape(sys.argv[1]),s);a=list(map(int,m.groups())) if m else sys.exit("нет: "+sys.argv[1]);print((a[0]+a[2])//2,(a[1]+a[3])//2)' "$1"; }
# Медленный эмулятор иногда показывает «Quickstep isn't responding» поверх всего: отвечаем «Wait».
calm() { for k in 1 2 3; do t=$(text); echo "$t" | grep -q "responding" || return 0; p=$(echo "$t" | python3 -c 'import re,sys;m=re.search(r"text=\"Wait\"[^>]*bounds=\"\[(\d+),(\d+)\]\[(\d+),(\d+)\]",sys.stdin.read());a=list(map(int,m.groups())) if m else [0,0,0,0];print((a[0]+a[2])//2,(a[1]+a[3])//2)'); adb shell input tap $p; sleep 2; done; }
tap() { calm; adb shell input tap $(at "$1"); sleep ${2:-2}; }
adb shell settings put global hide_error_dialogs 1 || true
sudo ip addr replace 198.51.100.1/32 dev lo
bin/stand -ip $IP > $D/vk.log 2>&1 & sudo -E bin/lastcall-server run > $D/srv.log 2>&1 & sleep 2; sudo chmod -R a+rwX $D
api() { sudo -E python3 tests/api.py "$1"; }
api '{"op":"user_add","name":"Анна Петрова"}'; api '{"op":"user_add","name":"Мама","free":true}'; api '{"op":"user_add","name":"Сергей, гараж"}'
api '{"op":"user_cash","id":1,"devices":2,"months":3}'; api '{"op":"settings","set":{"sbp_bank":"Т-Банк"}}'
for i in $(seq 40); do L=$(api '{"op":"device_link","id":1}' | python3 -c 'import json,sys;print(json.load(sys.stdin)["link"])') && break; sleep 1; done
adb install -r apk/client-debug.apk; adb install -r apk/admin-debug.apk
O=$(sudo -E bin/lastcall-server admin-link 10.0.2.2)
adb shell "run-as app.lastcall.admin sh -c 'mkdir -p shared_prefs; echo \"<?xml version=\\\"1.0\\\" encoding=\\\"utf-8\\\" standalone=\\\"yes\\\" ?><map><string name=\\\"link\\\">$O</string></map>\" > shared_prefs/AdminActivity.xml'"
adb shell am start -W -n app.lastcall.admin/.AdminActivity; shot admin-users 6
tap "Анна Петрова"; shot admin-user; adb shell input keyevent 4; sleep 1; tap "Оплаты"; shot admin-money; tap "Сервер" 3; shot admin-server
adb shell am force-stop app.lastcall.admin
adb shell am start -W -n app.lastcall.client/.MainActivity; shot client-welcome
adb shell "run-as app.lastcall.client sh -c 'mkdir -p files; echo http://$IP:8080 > files/stand'"; adb shell am force-stop app.lastcall.client
adb shell appops set app.lastcall.client ACTIVATE_VPN allow; adb shell pm grant app.lastcall.client android.permission.POST_NOTIFICATIONS
adb shell am start -W -a android.intent.action.VIEW -d "$L" app.lastcall.client; shot client-off
tap "Подключить" 1; shot client-busy 0; for i in $(seq 40); do text | grep -q 'text="Подключено"' && break; sleep 1; done; shot client-on 5
R=0; text | grep -q 'text="Подключено"' || R=1
adb shell ping -c 5 -W 2 198.51.100.1; api '{"op":"state"}' | tee shots/state.json | python3 -c 'import json,sys;d=json.load(sys.stdin)["users"];d=[x for u in d for x in u["list"] if x["id"]==1][0];print(d);sys.exit(not(d["online"] and d["bound"]))' || R=1
tap "Приложения" 3; shot client-apps; adb shell input keyevent 4; sleep 2; tap "Отключить"; shot client-stopped
# Установка сервера из приложения по SSH — на саму эту машину, под обычным пользователем с sudo.
sudo pkill -x lastcall-server; sleep 1
sudo useradd -m -s /bin/bash vps && echo 'vps:Test-pass1' | sudo chpasswd && sudo usermod -aG sudo vps
sudo mkdir -p /run/sshd && printf 'PasswordAuthentication yes\nKbdInteractiveAuthentication no\n' | sudo tee /etc/ssh/sshd_config.d/00-test.conf && sudo systemctl restart ssh
keys() { for k in "$@"; do adb shell input keyevent $k; done; }
adb shell pm clear app.lastcall.admin; adb shell am start -W -n app.lastcall.admin/.AdminActivity; shot setup
tap "Установить сервер"; adb shell input tap $(text | python3 -c 'import re,sys;a=list(map(int,re.search(r"class=\"android.widget.EditText\"[^>]*bounds=\"\[(\d+),(\d+)\]\[(\d+),(\d+)\]",sys.stdin.read()).groups()));print((a[0]+a[2])//2,(a[1]+a[3])//2)'); sleep 2
adb shell input text 10.0.2.2; keys 61 61 123 67 67 67 67; adb shell input text vps; keys 61; adb shell input text Test-pass1; shot setup-form; tap "НАЧАТЬ" 6 || tap "Начать" 6
shot setup-trust; tap "ПРОДОЛЖИТЬ" 3 || tap "Продолжить" 3; shot setup-progress 3; for i in $(seq 30); do text | grep -q 'text="Клиенты"' && break; sleep 2; done; shot setup-done
text | grep -q 'text="Клиенты"' && systemctl is-active lastcall || { R=1; sudo journalctl -u lastcall -u ssh -n 30 --no-pager; }
adb logcat -d | grep -iE 'AndroidRuntime|lastcall' | tail -60 > shots/log.txt; cp $D/*.log shots/; grep -q 'FATAL EXCEPTION' shots/log.txt && R=1
exit $R
