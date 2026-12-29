"""Проверка бота через поддельный Telegram: покупка, доступ в кредит, приглашения, права владельца."""
import http.server, json, os, queue, re, sqlite3, subprocess, sys, tempfile, threading, time
sys.path.insert(0, os.path.dirname(__file__))
updates, sent, uid = queue.Queue(), [], [0]
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_POST(self):
        b = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}") if self.headers.get("Content-Length") else json.loads(self.chunked())
        m = self.path.split("/")[-1]; r = True
        if m == "getMe": r = {"username": "lc_bot"}
        elif m == "getFile": r = {"file_path": "docs/" + b["file_id"]}
        elif m == "getUpdates":
            r = []
            try: r.append(updates.get(timeout=1)); 
            except queue.Empty: pass
        else: sent.append((m, b)); r = {"message_id": len(sent)}
        o = json.dumps({"ok": True, "result": r}).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(o))); self.end_headers(); self.wfile.write(o)
    def do_GET(self):
        # Файлы, присланные боту: «APK» с меткой версии, как в настоящем выпуске.
        f = self.path.split("/")[-1]
        o = FILES.get(f, b"")
        self.send_response(200 if o else 404); self.send_header("Content-Length", str(len(o))); self.end_headers(); self.wfile.write(o)
    def chunked(self):
        o = b""
        while (n := int(self.rfile.readline(), 16)): o += self.rfile.read(n); self.rfile.readline()
        self.rfile.readline(); return o
FILES = {"F1": b"PK..lib/arm64-v8a/liblastcall.so..assets/lastcall-client-0.3.0_x..PK", "W1": b"MZ..LASTCALL-APP:windows:0.3.0;..", "A1": b"PK..assets/lastcall-admin-0.3.0_..PK", "BAD": b"just bytes", "F2": b"PK..lib/arm64-v8a/liblastcall.so..assets/lastcall-client-0.3.1_x..PK"}
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=srv.serve_forever, daemon=True).start()
d = tempfile.mkdtemp(); B = os.environ.get("BIN", "target/release")
os.environ.update(LASTCALL_DB=d + "/t.db", LASTCALL_TG=f"http://127.0.0.1:{srv.server_port}", LASTCALL_NO_NAT="1", LASTCALL_RAPI="http://127.0.0.1:9", LASTCALL_FB="http://127.0.0.1:9")
for k in list(os.environ):
    if k.lower().endswith("_proxy"): del os.environ[k]
p = subprocess.Popen([B + "/lastcall-server", "run"], stderr=subprocess.DEVNULL); time.sleep(1)
from api import call
def push(u): uid[0] += 1; sent.clear(); updates.put({"update_id": uid[0], **u}); time.sleep(0.25); wait()
def wait():
    n = -1
    for _ in range(40):
        if len(sent) == n and n: return
        n = len(sent); time.sleep(0.12)
def msg(tg, text, name="Клиент", **k): push({"message": {"chat": {"id": tg, "type": "private"}, "from": {"id": tg, "first_name": name, "username": f"u{tg}"}, "text": text, **k}}); return last(tg)
def tap(tg, data): push({"callback_query": {"id": "1", "from": {"id": tg}, "message": {"message_id": 5}, "data": data}}); return last(tg)
def last(tg):
    t = [b.get("text", "") for m, b in sent if m == "answerCallbackQuery" and b.get("text")] + [b["text"] for m, b in sent if b.get("chat_id") == tg and "text" in b]
    return re.sub(r"</?b>", "", "\n".join(t))
def buttons(tg): return [x.get("callback_data") for m, b in sent if b.get("chat_id") == tg for r in (b.get("reply_markup") or {}).get("inline_keyboard", []) for x in r]
def ok(c, what): print(("  + " if c else "  ОШИБКА ") + what); ok.bad += not c
ok.bad = 0
user = lambda tg: next(u for u in call({"op": "state"})["users"] if u["tg"] == tg)
try:
    call({"op": "settings", "set": {"bot_token": "1:x", "sbp_bank": "Банк", "sbp_name": "Иван И.", "support": "@help"}}); time.sleep(6)
    code = call({"op": "state"})["server"]["admin_code"]
    ok("владелец" not in msg(666, "/start admin_0000"), "чужой код владельца не даёт прав")
    ok("Вы владелец" in msg(1, f"/start admin_{code}"), "владелец привязан")
    ok("владелец" not in msg(667, f"/start admin_{code}"), "код владельца одноразовый")
    t = msg(10, "/start"); ok("Подписки пока нет" in t and "trial" in buttons(10), "новый клиент видит пробный период")
    ok("Подписка до" in tap(10, "trial"), "пробный период включён")
    ok("использован" in tap(10, "trial"), "второй раз пробный не дают")
    tap(10, "buy"); ok(buttons(10)[:2] == ["m:1", "m:2"], "выбор устройств")
    ok("700 ₽" not in tap(10, "m:1") and "o:1:3" in buttons(10), "выбор срока")
    msg(20, "/start ref_" + str(user(10)["id"]), "Друг")
    ok("Как вас зовут в банке" in tap(20, "o:1:1"), "перед первой оплатой бот спрашивает имя отправителя")
    ok("первую букву" in msg(20, "12345"), "цифры вместо имени не принимаются")
    t = msg(20, "Пётр  С."); pid = next(b for b in buttons(20) if b.startswith("paid:")); s = re.search(r"Переведите ([\d,]+) ₽", t).group(1)
    ok(249 < float(s.replace(",", ".")) < 250 and "номер владельца в Банк" in t and "+7" not in t and "Пётр С." in t, f"счёт на {s} ₽: банк без номера, имя отправителя")
    ok("на 24 часа" in t and "Номера нет" in t and any(x.get("url") == "https://t.me/help" for m, b in sent for r in (b.get("reply_markup") or {}).get("inline_keyboard", []) for x in r), "в счёте сказано про 24 часа и есть поддержка")
    ok("не ваша" in tap(10, pid), "чужую заявку отметить нельзя")
    t = tap(20, pid); n = pid.split(":")[1]
    ok("Доступ уже открыт" in t and user(20)["active"], "после «Я оплатил» доступ открыт на сутки")
    ok(f"ok:{n}" in buttons(1) and s in last(1) and "Пётр С." in last(1), "владелец получил запрос с суммой и именем отправителя")
    ok("только владелец" in tap(20, f"ok:{n}") and user(20)["until"] == 0, "клиент не может подтвердить сам себе")
    ok("проверяем" in tap(20, pid), "повторное нажатие ничего не даёт")
    ok("проверяется" in tap(20, "o:1:1"), "новая заявка до решения не создаётся")
    tap(1, f"no:{n}"); ok(not user(20)["active"], "«Не пришло» сразу закрывает доступ")
    tap(20, "o:1:1"); pid = next(b for b in buttons(20) if b.startswith("paid:")); n = pid.split(":")[1]
    ok("на 24 часа" not in last(20), "во втором счёте 24 часа не обещаны")
    ok("после подтверждения" in tap(20, pid) and not user(20)["active"], "второй раз подряд доступ в кредит не открывается")
    ok("Раньше не приходило: 1" in last(1), "владелец видит прошлый отказ")
    t = tap(1, f"ok:{n}"); ok("Подтверждено" in t and user(20)["active"], "подтверждение продлило подписку")
    ok(any("Вам добавили 7 дней" in b.get("text", "") for m, b in sent if b.get("chat_id") == 10) and user(10)["balance"] == 0, "пригласившему добавили 7 дней")
    a = user(20)["until"]; ok("уже была" in tap(1, f"ok:{n}") and user(20)["until"] == a, "двойное подтверждение не продлевает дважды")
    ok(30 <= (a - time.time()) / 86400 <= 34.1, f"срок: месяц и 3 дня за приглашение ({(a - time.time()) / 86400:.1f} дн.)")
    m = call({"op": "user_add", "name": "Бабушка", "free": True}); l = call({"op": "user_tg", "id": m["id"]}); c = l.split("start=")[1]
    ok("привязана" in msg(30, "/start " + c) and user(30)["name"] == "Бабушка", "клиент без Telegram привязан ссылкой")
    ok("не действует" in msg(31, "/start " + c), "ссылка привязки одноразовая")
    ok("бессрочный" in msg(30, "/start") and "buy" not in buttons(30), "бесплатному не предлагают платить")
    ok("Сохранено: Android 0.3.0" in msg(1, "", document={"file_id": "F1", "file_name": "LastCall-arm64-v8a.apk"}), "владелец прислал APK: версия узнана")
    ok("не файл из выпуска" in msg(1, "", document={"file_id": "BAD", "file_name": "x.apk"}), "чужой APK не принимается")
    msg(20, "/start"); ok("apk" in buttons(20), "APK раздаёт бот")
    tap(20, "apk"); ok(any(b.get("document") == "F1" for m, b in sent), "единственный файл бот отдаёт сразу")
    msg(20, "", document={"file_id": "EVIL", "file_name": "x.apk"}); tap(20, "apk"); ok(any(b.get("document") == "F1" for m, b in sent), "клиент не может подменить APK")
    ok("Windows 0.3.0" in msg(1, "", document={"file_id": "W1", "file_name": "LastCall-Windows.exe"}).replace("Сохранено: ", ""), "владелец прислал программу для Windows")
    msg(1, "", document={"file_id": "A1", "file_name": "LastCall-Admin.apk"})
    t = tap(20, "apk"); ok("Для какого устройства" in t and "app:windows" in buttons(20) and "app:admin" not in buttons(20), "клиент выбирает Android или Windows, админки не видит")
    tap(20, "app:admin"); ok(not any(b.get("document") == "A1" for m, b in sent), "админку клиенту не отдать")
    msg(1, "/start"); tap(1, "apk"); ok("app:admin" in buttons(1), "владельцу доступна и админка")
    ok(any(a["kind"] == "windows" and a["version"] == "0.3.0" for a in call({"op": "state"})["server"]["apps"]), "админка видит файлы на сервере")
    ok("устарела" in tap(20, "zzz") and "Такого тарифа" in tap(20, "o:99:1") and "Такого тарифа" in tap(20, "o:1:-5"), "поддельные кнопки отклоняются")
    try: call({"op": "state"}, "чужой".encode().hex()); ok(False, "API без ключа")
    except SystemExit as e: ok("запрещён" in str(e), "API без ключа закрыт")
    try: call({"op": "settings", "set": {"private_key": "00"}}); ok(False, "ключ")
    except SystemExit: ok(True, "ключ сервера через API не меняется")
    ok("Подключить телефон" in json.dumps(buttons(20), ensure_ascii=False) or "Одна ссылка" in msg(20, "/connect"), "команда /connect")
    ok("Как подключиться" in msg(20, "/help") and ("Сколько телефонов" in (t := msg(20, "/buy")) or "Продлить так же" in t), "команды /help и /buy")
    ok("Оплат на проверке нет" in msg(1, "/pending"), "владелец видит /pending")
    ok("Сколько" not in msg(20, "/pending") and "Подписка" in last(20), "клиенту /pending не доступна")
    t = tap(20, "buy"); ok("Сейчас: подписка до" in t and "m:1" in buttons(20) and not any(x == "m:0" for x in buttons(20)), "продление: текущее число устройств первым")
    call({"op": "user_devices", "id": user(20)["id"], "devices": 2}); t = tap(20, "buy")
    ok("m:1" not in buttons(20) and "m:2" in buttons(20), "пока подписка действует, устройств меньше не выбрать")
    ok("Пока подписка действует" in tap(20, "o:1:1"), "поддельная кнопка на меньше устройств отклоняется")
    t = tap(20, "m:2"); ok(", до " in json.dumps(sent, ensure_ascii=False), "у каждого срока видна дата окончания")
    # Меню владельца.
    ok("только владелец" in tap(20, "adm") and "только владелец" in tap(20, "cm:1"), "клиенту меню владельца недоступно")
    msg(1, "/start"); ok("adm" in buttons(1), "у владельца в меню есть «Управление»")
    t = tap(1, "adm"); ok("Клиентов:" in t and "pend" in buttons(1) and "up" in buttons(1) and "cl:0" in buttons(1), "панель владельца: сводка и кнопки")
    t = tap(1, "cl:0"); cid = user(20)["id"]; ok(f"cu:{cid}" in buttons(1), "список клиентов")
    before = user(20)["until"]; t = tap(1, f"cm:{cid}"); ok(user(20)["until"] > before + 27 * 86400, "владелец продлил клиенту месяц из бота")
    ok("Загрузка обновления" in tap(1, "up"), "кнопка «Загрузить обновление» объясняет, что прислать")
    t = msg(1, "", document={"file_id": "F2", "file_name": "LastCall-Android.apk"}); ok("Android 0.3.1" in t and "Было 0.3.0" in t and "nt:android-arm64" in buttons(1), "после загрузки бот предлагает разослать")
    tap(1, "nt:android-arm64"); time.sleep(1); wait()
    ok(any(b.get("chat_id") == 20 and "Вышла новая версия" in b.get("text", "") for m, b in sent), "клиент получил сообщение о новой версии")
    ok("уже сообщали" in tap(1, "nt:android-arm64"), "второй раз о той же версии не рассылается")
    call({"op": "settings", "set": {"admin_names": "@Boss"}})
    push({"message": {"chat": {"id": 77, "type": "private"}, "from": {"id": 77, "first_name": "Б", "username": "boss"}, "text": "/start"}})
    ok("adm" in buttons(77), "владелец по имени из админки узнан")
    ok("adm" not in (msg(78, "/start"), buttons(78))[1], "чужое имя — обычный клиент")
    ok(p.poll() is None, "сервер работает")
finally: p.kill()
sys.exit(ok.bad > 0)
