//! Telegram-бот: подписка, оплата по СБП, приглашения. Владельцу — подтверждение оплаты одной кнопкой.
use crate::db::{Claim, Confirmed, Payment, User};
use crate::{time, App};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use crate::time::DAY;
use std::time::Duration;

#[derive(Default)]
pub struct Tg { name: Mutex<String>, uploading: Mutex<std::collections::HashSet<i64>> }
impl Tg { pub fn name(&self) -> String { self.name.lock().unwrap().clone() } }

pub fn rub(k: i64) -> String { if k % 100 == 0 { format!("{} ₽", k / 100) } else { format!("{},{:02} ₽", k / 100, (k % 100).abs()) } }
pub fn plural(n: i64, one: &str, few: &str, many: &str) -> String {
    let w = match (n % 10, n % 100) { (_, 11..=14) => many, (1, _) => one, (2..=4, _) => few, _ => many };
    format!("{n} {w}")
}
fn months(n: i64) -> String { plural(n, "месяц", "месяца", "месяцев") }
fn devices(n: i64) -> String { plural(n, "устройство", "устройства", "устройств") }
fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

fn http(secs: u64) -> ureq::Agent { ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(secs))).http_status_as_error(false).build().into() }
fn call(app: &App, method: &str, body: Value, secs: u64) -> Result<Value, String> {
    let token = app.db.lock().unwrap().get("bot_token");
    if token.is_empty() { return Err("бот не настроен".into()); }
    let base = std::env::var("LASTCALL_TG").unwrap_or("https://api.telegram.org".into());
    // Адрес содержит ключ бота, поэтому в сообщение об ошибке он не попадает.
    let mut r = http(secs).post(format!("{base}/bot{token}/{method}")).send_json(&body).map_err(|_| "Telegram не отвечает".to_string())?;
    let v: Value = r.body_mut().read_json().map_err(|_| "Telegram ответил непонятно".to_string())?;
    if v["ok"] == true { Ok(v["result"].clone()) } else { Err(format!("Telegram: {}", v["description"].as_str().unwrap_or("отказ"))) }
}
type Keys = Vec<Vec<(String, String)>>;
fn markup(k: Keys) -> Value {
    json!({"inline_keyboard": k.into_iter().map(|r| r.into_iter().map(|(t, d)| if d.starts_with("https://") || d.starts_with("tg://") { json!({"text": t, "url": d}) } else { json!({"text": t, "callback_data": d}) }).collect::<Vec<_>>()).collect::<Vec<_>>()})
}
fn b(t: impl Into<String>, d: impl Into<String>) -> (String, String) { (t.into(), d.into()) }
pub fn say(app: &App, chat: i64, text: &str, keys: Keys) {
    if chat == 0 { return; }
    let mut m = json!({"chat_id": chat, "text": text, "parse_mode": "HTML", "link_preview_options": {"is_disabled": true}});
    if !keys.is_empty() { m["reply_markup"] = markup(keys); }
    if let Err(e) = call(app, "sendMessage", m, 20) { app.trouble(e); }
}
/// Меняет сообщение с кнопками; если нельзя — присылает новое.
fn show(app: &App, chat: i64, msg: i64, text: &str, keys: Keys) {
    if msg != 0 {
        let m = json!({"chat_id": chat, "message_id": msg, "text": text, "parse_mode": "HTML", "link_preview_options": {"is_disabled": true}, "reply_markup": markup(keys.clone())});
        match call(app, "editMessageText", m, 20) { Ok(_) => return, Err(e) if e.contains("not modified") => return, _ => {} }
    }
    say(app, chat, text, keys);
}

pub fn poll(app: Arc<App>) {
    let mut offset = 0i64;
    let mut token = String::new();
    loop {
        let t = app.db.lock().unwrap().get("bot_token");
        if t.is_empty() { app.tg.name.lock().unwrap().clear(); std::thread::sleep(Duration::from_secs(5)); continue; }
        if t != token {
            match call(&app, "getMe", json!({}), 20) {
                Ok(v) => { *app.tg.name.lock().unwrap() = v["username"].as_str().unwrap_or("").into(); token = t; offset = 0; commands(&app); }
                Err(e) => { app.tg.name.lock().unwrap().clear(); app.trouble(e); std::thread::sleep(Duration::from_secs(15)); continue; }
            }
        }
        match call(&app, "getUpdates", json!({"offset": offset, "timeout": 50, "allowed_updates": ["message", "callback_query"]}), 65) {
            Ok(v) => for u in v.as_array().into_iter().flatten() {
                offset = u["update_id"].as_i64().unwrap_or(offset) + 1;
                update(&app, u);
            },
            Err(e) => { app.trouble(e); std::thread::sleep(Duration::from_secs(5)); }
        }
    }
}

/// Владелец ли это. Кроме тех, кто стал владельцем по ссылке из админки, владельцами
/// считаются имена из настройки «Владельцы в боте» (а пока она пуста — имя поддержки).
fn is_admin(app: &App, chat: i64, from: &Value) -> bool {
    let d = app.db.lock().unwrap();
    if d.admins().contains(&chat) { return true; }
    let Some(me) = from["username"].as_str().map(|n| n.to_lowercase()) else { return false };
    let names = d.get("admin_names");
    let names = if names.trim().is_empty() { d.get("support") } else { names };
    let ok = names.split([',', ' ', ';', '\n']).map(|n| n.trim().trim_start_matches('@').to_lowercase()).any(|n| !n.is_empty() && n == me);
    if ok { d.add_admin(chat).ok(); drop(d); commands(app); }
    ok
}

fn update(app: &Arc<App>, u: &Value) {
    if let Some(m) = u.get("message") {
        let chat = m["chat"]["id"].as_i64().unwrap_or(0);
        if m["chat"]["type"] != "private" { return; }
        let from = &m["from"];
        let admin = is_admin(app, chat, from);
        // Владелец присылает файл приложения боту: сервер хранит его, бот раздаёт клиентам,
        // а приложения видят новую версию и обновляются через туннель.
        if let (true, Some(f)) = (admin, m["document"]["file_id"].as_str()) {
            let name = m["document"]["file_name"].as_str().unwrap_or("").to_string();
            app.tg.uploading.lock().unwrap().remove(&chat);
            if name.ends_with(".apk") || name.ends_with(".exe") {
                say(app, chat, &format!("Получил {}, проверяю…", esc(&name)), vec![]);
                let (text, keys) = match upload(app, f, &name) { Ok(x) => x, Err(e) => (format!("Не сохранил {}: {e}", esc(&name)), vec![vec![b("Загрузить другой файл", "up")], vec![b("Управление", "adm")]]) };
                return say(app, chat, &text, keys);
            }
            return say(app, chat, "Нужен файл .apk или .exe со страницы выпуска.", vec![vec![b("Загрузить обновление", "up")]]);
        }
        let text = m["text"].as_str().unwrap_or("");
        let arg = text.strip_prefix("/start ").unwrap_or("").trim();
        // Ответ на вопрос «как вас зовут в банке».
        if !text.starts_with('/') && !text.trim().is_empty() {
            let me = app.db.lock().unwrap().by_tg(chat);
            if let Some(u) = me.filter(|u| !u.asking.is_empty()) {
                let r = app.db.lock().unwrap().set_payer(u.id, text);
                match r {
                    Ok(order) => { if let Err(e) = press(app, chat, 0, &format!("o:{order}")) { say(app, chat, &esc(&e), vec![]); } }
                    Err(e) => say(app, chat, &esc(&e), vec![]),
                }
                return;
            }
        }
        if let Some(code) = arg.strip_prefix("admin_") {
            let d = app.db.lock().unwrap();
            if !code.is_empty() && code == d.get("admin_code") {
                d.add_admin(chat).ok();
                d.set("admin_code", &lastcall_core::hex(&lastcall_core::random::<8>())).ok();
                drop(d);
                commands(app);
                return say(app, chat, "Вы владелец. Сюда будут приходить оплаты на проверку.\n\nВсё управление — в меню «Управление» (или команда /admin): оплаты, клиенты, загрузка новых версий приложений.", vec![vec![b("⚙️ Управление", "adm")]]);
            }
        }
        if let Some(code) = arg.strip_prefix("link_") {
            let r = app.db.lock().unwrap().attach(code, chat);
            match r { Ok(u) => { app.refresh(u.id); say(app, chat, "Подписка привязана к вашему Telegram.", vec![]); } Err(e) => return say(app, chat, &esc(&e), vec![]) }
        }
        let me = app.db.lock().unwrap().by_tg(chat);
        let me = match me {
            Some(u) => u,
            None => {
                let mut name = format!("{} {}", from["first_name"].as_str().unwrap_or(""), from["last_name"].as_str().unwrap_or("")).trim().to_string();
                if name.is_empty() { name = format!("Telegram {chat}"); }
                let mut d = app.db.lock().unwrap();
                let by = arg.strip_prefix("ref_").map_or(0, |c| d.inviter(c));
                match d.add_user(&name, chat, false, by) {
                    Ok(u) => { if let Some(n) = from["username"].as_str() { d.edit_user(u.id, None, Some(&format!("@{n}")), None, None).ok(); } u }
                    Err(e) => { drop(d); return app.trouble(e); }
                }
            }
        };
        let cmd = text.split(['@', ' ']).next().unwrap_or("");
        let admin = app.db.lock().unwrap().admins().contains(&chat);
        let r = match cmd {
            "/buy" => press(app, chat, 0, "buy"),
            "/connect" => press(app, chat, 0, "dev"),
            "/app" => if downloads(app, admin).is_empty() { Err("Приложение пока не загружено. Напишите в поддержку".into()) } else { press(app, chat, 0, "apk") },
            "/invite" => press(app, chat, 0, "ref"),
            "/help" => { help(app, chat); Ok(()) }
            "/pending" if admin => { pending(app, chat); Ok(()) }
            "/admin" if admin => press(app, chat, 0, "adm"),
            _ => { home(app, &me, 0); Ok(()) }
        };
        if let Err(e) = r { say(app, chat, &esc(&e), vec![vec![b("Меню", "home")]]); }
        return;
    }
    if let Some(q) = u.get("callback_query") {
        let chat = q["from"]["id"].as_i64().unwrap_or(0);
        let msg = q["message"]["message_id"].as_i64().unwrap_or(0);
        is_admin(app, chat, &q["from"]);
        let r = press(app, chat, msg, q["data"].as_str().unwrap_or(""));
        let mut a = json!({"callback_query_id": q["id"]});
        if let Err(e) = r { a["text"] = json!(e.chars().take(190).collect::<String>()); a["show_alert"] = json!(true); }
        call(app, "answerCallbackQuery", a, 20).ok();
    }
}

fn status(u: &User) -> String {
    if u.blocked { return "Доступ приостановлен".into(); }
    if u.free { return "Доступ: бессрочный".into(); }
    if u.until > time::now() { return format!("Подписка до <b>{}</b>, {}", time::date(u.until), devices(u.devices)); }
    if u.credit_until > time::now() { return format!("Оплата проверяется. Доступ открыт до <b>{}</b> (МСК)", time::date_time(u.credit_until)); }
    if u.until > 0 { format!("Подписка закончилась {}", time::date(u.until)) } else { "Подписки пока нет".into() }
}
/// Скачивает файл из Telegram, узнаёт вид и версию, сохраняет.
fn upload(app: &App, file_id: &str, name: &str) -> Result<(String, Keys), String> {
    let f = call(app, "getFile", json!({"file_id": file_id}), 30)?;
    let path = f["file_path"].as_str().ok_or("Telegram не отдал файл (больше 20 МБ?)")?;
    let token = app.db.lock().unwrap().get("bot_token");
    let base = std::env::var("LASTCALL_TG").unwrap_or("https://api.telegram.org".into());
    let mut r = http(120).get(format!("{base}/file/bot{token}/{path}")).call().map_err(|_| "Telegram не отдал файл".to_string())?;
    let data = r.body_mut().with_config().limit(60 << 20).read_to_vec().map_err(|_| "файл не скачался".to_string())?;
    let (kind, version) = crate::apps::identify(name, &data).ok_or("это не файл из выпуска LastCall (нужен APK или EXE со страницы выпуска)")?;
    let old = app.apps.get(&kind).map(|f| f.version);
    app.apps.put(&kind, &version, name, data, file_id)?;
    let mut t = format!("Сохранено: <b>{} {version}</b>.", crate::apps::title(&kind));
    match &old { Some(o) if crate::apps::newer(&version, o) => t += &format!(" Было {o}: приложения сами предложат обновиться."), Some(o) if *o == version => t += " Эта версия уже была.", Some(o) => t += &format!(" Внимание: было {o}, это старее."), None => {} }
    let mut k: Keys = vec![];
    if kind == "admin" { t += "\nАдминка обновится в приложении владельца."; }
    else {
        t += "\nКлиенты получат его и по кнопке «Скачать приложение».";
        let n = audience(app, &kind).len();
        let fresh = old.as_ref().is_none_or(|o| crate::apps::newer(&version, o));
        if n > 0 && fresh { t += &format!("\n\nСообщить клиентам о новой версии? Получат {}.", plural(n as i64, "человек", "человека", "человек")); k.push(vec![b("Разослать", format!("nt:{kind}")), b("Не сообщать", "adm")]); }
    }
    if k.is_empty() { k.push(vec![b("Управление", "adm")]); }
    Ok((t, k))
}
/// Что можно скачать клиенту: админку — только владельцу. Старый способ (один APK в настройке) тоже работает.
fn downloads(app: &App, admin: bool) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = app.apps.list().into_iter().filter(|f| admin || f.kind != "admin").filter(|f| !f.tg.is_empty()).map(|f| (f.kind.clone(), format!("{} {}", crate::apps::title(&f.kind), f.version))).collect();
    if !v.iter().any(|x| x.0.starts_with("android")) && !app.db.lock().unwrap().get("apk").is_empty() { v.insert(0, ("apk".into(), "Android".into())); }
    v
}
fn home(app: &App, u: &User, msg: i64) {
    let apk = !downloads(app, false).is_empty();
    let d = app.db.lock().unwrap();
    let (trial, support, days) = (d.num("trial_days") > 0 && !u.trial_used && !u.free && u.until == 0, d.get("support"), d.num("trial_days"));
    let ref_on = d.num("ref_on") == 1;
    drop(d);
    let mut t = status(u);
    if u.balance != 0 { t += &format!("\nБаланс: {}", rub(u.balance)); }
    let mut k: Keys = vec![];
    if app.db.lock().unwrap().admins().contains(&u.tg) { k.push(vec![b("⚙️ Управление", "adm")]); }
    if u.active() { k.push(vec![b("Подключить телефон", "dev")]); }
    if trial { k.push(vec![b(format!("Попробовать {} бесплатно", plural(days, "день", "дня", "дней")), "trial")]); }
    if !u.free { k.push(vec![b(if u.until > 0 { "Продлить" } else { "Купить подписку" }, "buy")]); }
    if apk { k.push(vec![b("Скачать приложение", "apk")]); }
    if ref_on && !u.free { k.push(vec![b("Пригласить друга", "ref")]); }
    if let Some(s) = support.strip_prefix('@') { k.push(vec![b("Поддержка", format!("https://t.me/{s}"))]); }
    show(app, u.tg, msg, &t, k);
}

fn press(app: &Arc<App>, chat: i64, msg: i64, data: &str) -> Result<(), String> {
    let p: Vec<&str> = data.split(':').collect();
    let n = |i: usize| p.get(i).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
    // Кнопки владельца: право проверяется по списку, а не по самой кнопке.
    if matches!(p[0], "ok" | "no") {
        if !app.db.lock().unwrap().admins().contains(&chat) { return Err("Это может только владелец".into()); }
        let t = decide(app, n(1), p[0] == "ok")?;
        show(app, chat, msg, &t, vec![]);
        return Ok(());
    }
    if matches!(p[0], "adm" | "pend" | "up" | "nt" | "cl" | "cu" | "cm" | "cs" | "cb") {
        if !app.db.lock().unwrap().admins().contains(&chat) { return Err("Это может только владелец".into()); }
        return admin(app, chat, msg, &p);
    }
    let u = app.db.lock().unwrap().by_tg(chat).ok_or("Нажмите /start")?;
    if u.blocked { return Err("Доступ приостановлен. Напишите в поддержку".into()); }
    let back = || vec![b("Назад", "home")];
    match p[0] {
        "home" => { if !u.asking.is_empty() { app.db.lock().unwrap().ask_payer(u.id, "")?; } home(app, &u, msg) }
        "trial" => { let u = app.db.lock().unwrap().trial(u.id)?; app.refresh(u.id); home(app, &u, msg); }
        "buy" => {
            let d = app.db.lock().unwrap();
            let active = u.until > time::now();
            // Пока подписка действует, устройств можно оставить столько же или добавить.
            let from = if active { u.devices.max(1) } else { 1 };
            let k: Keys = (from..=d.num("max_devices").max(from)).map(|i| vec![b(if active && i == u.devices { format!("Продлить: {} — {} в месяц", devices(i), rub(d.price(i))) } else { format!("{} — {} в месяц", devices(i), rub(d.price(i))) }, format!("m:{i}"))]).chain([back()]).collect();
            drop(d);
            let t = if active { format!("Сейчас: подписка до {}, {}.\n\nПродлить так же или добавить телефоны?", time::date(u.until), devices(u.devices)) } else { "Сколько телефонов подключить?".to_string() };
            show(app, chat, msg, &t, k);
        }
        "m" => {
            let dv = n(1);
            let (price, ends) = { let d = app.db.lock().unwrap(); (d.price(dv), [1, 3, 6, 12].map(|m| d.preview(u.id, dv, m).unwrap_or(0))) };
            let mut t = format!("{}: на какой срок?", devices(dv));
            if u.until > time::now() && dv != u.devices { t += &format!("\n\nОставшиеся дни пересчитаем по цене {}: так выходит честно, доплачивать за них не нужно.", devices(dv)); }
            let k: Keys = [1i64, 3, 6, 12].iter().zip(ends).map(|(m, e)| vec![b(format!("{} — {}, до {}", months(*m), rub(price * m), time::date(e)), format!("o:{dv}:{m}"))]).chain([vec![b("Назад", "buy")]]).collect();
            show(app, chat, msg, &t, k);
        }
        "o" => {
            let (bank, support, hours) = { let d = app.db.lock().unwrap(); (d.get("sbp_bank"), d.get("support"), d.num("credit_hours")) };
            if bank.is_empty() { return Err("Оплата пока не настроена. Напишите в поддержку".into()); }
            let order = format!("{}:{}", n(1), n(2));
            if u.payer.is_empty() || p.get(3) == Some(&"name") {
                app.db.lock().unwrap().ask_payer(u.id, &order)?;
                show(app, chat, msg, "Как вас зовут в банке?\n\nНапишите в ответ имя и первую букву фамилии, как их увидит владелец в переводе. Например: <b>Иван П.</b>", vec![vec![b("Отмена", "home")]]);
                return Ok(());
            }
            let pay = app.db.lock().unwrap().order(u.id, n(1), n(2))?;
            if pay.amount == 0 {
                show(app, chat, msg, &format!("{}, {}: {} с баланса.", devices(pay.devices), months(pay.months), rub(pay.from_balance)), vec![vec![b("Оплатить с баланса", format!("bal:{}", pay.id))], back()]);
                return Ok(());
            }
            let name = app.db.lock().unwrap().get("sbp_name");
            let end = app.db.lock().unwrap().preview(u.id, pay.devices, pay.months).unwrap_or(0);
            let mut t = format!("Переведите <b>{}</b> по СБП на номер владельца в <b>{}</b>.", rub(pay.amount), esc(&bank));
            if !name.is_empty() { t += &format!("\nПолучатель: {}", esc(&name)); }
            t += "\nНомера нет? Напишите в поддержку.\n\nКопейки важны: по ним владелец находит ваш перевод.";
            t += &format!("\nОтправитель: <b>{}</b>", esc(&u.payer));
            if pay.from_balance > 0 { t += &format!("\nЕщё {} спишем с баланса.", rub(pay.from_balance)); }
            t += &format!("\n\nПосле оплаты: подписка до <b>{}</b>, {}.", time::date(end), devices(pay.devices));
            if hours > 0 && !u.credit_used && u.until < crate::time::now() + hours * 3600 {
                t += &format!("\n\nПосле перевода нажмите «Я оплатил»: доступ откроется на {}, пока владелец проверяет оплату.", plural(hours, "час", "часа", "часов"));
            } else { t += "\n\nПосле перевода нажмите «Я оплатил»."; }
            let mut k = vec![vec![b("Я оплатил", format!("paid:{}", pay.id))], vec![b("Другое имя отправителя", format!("o:{order}:name"))]];
            if let Some(s) = support.strip_prefix('@') { k.push(vec![b("Поддержка", format!("https://t.me/{s}"))]); }
            k.push(vec![b("Отмена", format!("x:{}", pay.id))]);
            show(app, chat, msg, &t, k);
        }
        "x" => { app.db.lock().unwrap().cancel(n(1), u.id)?; home(app, &u, msg); }
        "bal" => {
            let pay = app.db.lock().unwrap().payment(n(1))?;
            if pay.user != u.id || pay.kind != "balance" { return Err("Это не ваша заявка".into()); }
            let c = app.db.lock().unwrap().confirm(pay.id)?;
            app.refresh(u.id);
            home(app, &c.user, msg);
        }
        "paid" => {
            let c = app.db.lock().unwrap().claim(n(1), u.id)?;
            app.refresh(u.id);
            let t = match c {
                Claim::Credit(until) => format!("Спасибо! Проверяем перевод.\n\nДоступ уже открыт до <b>{}</b> (МСК). Когда оплата подтвердится, он продлится автоматически.", time::date_time(until)),
                Claim::Wait("active") => "Спасибо! Проверяем перевод. Подписка ещё действует, новый срок добавится после подтверждения.".into(),
                Claim::Wait(_) => "Спасибо! Проверяем перевод. Доступ откроется после подтверждения, мы сразу напишем.".into(),
            };
            show(app, chat, msg, &t, vec![back()]);
            let (pay, admins) = { let d = app.db.lock().unwrap(); (d.payment(n(1))?, d.admins()) };
            let u = app.db.lock().unwrap().user(u.id)?;
            for a in admins { say(app, a, &request(app, &pay, &u, ""), ask(pay.id)); }
        }
        "dev" => {
            if !u.active() { return Err("Сначала оформите подписку".into()); }
            let ds = app.db.lock().unwrap().devices(u.id)?;
            let k: Keys = ds.iter().take(u.devices as usize).enumerate().map(|(i, d)| vec![b(if d.bound { format!("{}. {}", i + 1, if d.name.is_empty() { "Телефон" } else { &d.name }) } else { format!("{}. Свободно — подключить", i + 1) }, format!("d:{}", d.id))]).chain([back()]).collect();
            show(app, chat, msg, "Одна ссылка работает на одном телефоне. Выберите место:", k);
        }
        "d" => {
            let (d, link) = { let db = app.db.lock().unwrap(); let d = db.device(n(1))?; if d.user != u.id { return Err("Это не ваше устройство".into()); } let l = db.link(&d); (d, l) };
            if !u.active() { return Err("Сначала оформите подписку".into()); }
            let t = format!("Нажмите на ссылку, чтобы скопировать её. Затем откройте приложение LastCall и нажмите «Вставить ссылку».\n\n<code>{}</code>\n\nНикому её не пересылайте: ссылка только для одного телефона.", link?);
            let mut k: Keys = vec![];
            if d.bound { k.push(vec![b("Подключить другой телефон вместо этого", format!("r:{}", d.id))]); }
            k.push(vec![b("Назад", "dev")]);
            show(app, chat, msg, &t, k);
        }
        "r" => {
            { let db = app.db.lock().unwrap(); if db.device(n(1))?.user != u.id { return Err("Это не ваше устройство".into()); } db.reset_device(n(1), false)?; }
            app.refresh(u.id);
            return press(app, chat, msg, &format!("d:{}", n(1)));
        }
        "apk" => {
            let admin = app.db.lock().unwrap().admins().contains(&chat);
            let v = downloads(app, admin);
            if v.len() == 1 { return press(app, chat, msg, &format!("app:{}", v[0].0)); }
            if v.is_empty() { return Err("Приложение пока не загружено. Напишите в поддержку".into()); }
            let k: Keys = v.into_iter().map(|(kind, t)| vec![b(t, format!("app:{kind}"))]).chain([back()]).collect();
            show(app, chat, msg, "Для какого устройства?", k);
        }
        "app" => {
            let kind = p.get(1).copied().unwrap_or("");
            let (f, caption) = if kind == "apk" { (app.db.lock().unwrap().get("apk"), "Откройте файл и разрешите установку.") } else {
                let admin = app.db.lock().unwrap().admins().contains(&chat);
                let f = app.apps.get(kind).filter(|f| admin || f.kind != "admin").ok_or("Такого файла нет")?;
                (f.tg, if kind == "windows" { "Запустите файл на компьютере. Windows может спросить разрешение — это нужно для VPN." } else { "Откройте файл и разрешите установку." })
            };
            call(app, "sendDocument", json!({"chat_id": chat, "document": f, "caption": caption}), 30)?;
        }
        "ref" => {
            let d = app.db.lock().unwrap();
            let (all, paid) = d.invited(u.id);
            let t = format!("Ваша ссылка для друга:\n<code>https://t.me/{}?start=ref_{}</code>\n\nКогда друг оплатит в первый раз, вам добавим {} подписки, а ему — {}.\n\nПришли по ссылке: {all}, оплатили: {paid}", app.tg.name(), u.id, plural(d.num("ref_inviter_days"), "день", "дня", "дней"), plural(d.num("ref_days"), "день", "дня", "дней"));
            drop(d);
            show(app, chat, msg, &t, vec![back()]);
        }
        _ => return Err("Кнопка устарела, нажмите /start".into()),
    }
    Ok(())
}

/// Команды в меню Telegram (кнопка слева от поля ввода и подсказки после «/»).
fn commands(app: &App) {
    let list = |v: &[(&str, &str)]| json!(v.iter().map(|(c, d)| json!({"command": c, "description": d})).collect::<Vec<_>>());
    let base = [("start", "Главное меню"), ("buy", "Купить или продлить"), ("connect", "Подключить телефон"), ("app", "Скачать приложение"), ("invite", "Пригласить друга"), ("help", "Помощь и поддержка")];
    if let Err(e) = call(app, "setMyCommands", json!({"commands": list(&base)}), 20) { app.trouble(e); }
    call(app, "setChatMenuButton", json!({"menu_button": {"type": "commands"}}), 20).ok();
    let mut own = base.to_vec();
    own.insert(1, ("admin", "Управление (владелец)"));
    own.push(("pending", "Оплаты на проверке"));
    let admins = app.db.lock().unwrap().admins();
    for a in admins { call(app, "setMyCommands", json!({"commands": list(&own), "scope": {"type": "chat", "chat_id": a}}), 20).ok(); }
}
/// Кому сообщать о новой версии: клиентам с Telegram и действующим доступом, у кого есть устройство этого вида.
fn audience(app: &App, kind: &str) -> Vec<User> {
    let d = app.db.lock().unwrap();
    d.users().unwrap_or_default().into_iter().filter(|u| u.tg != 0 && u.active()).filter(|u| {
        let ds: Vec<_> = d.devices(u.id).unwrap_or_default().into_iter().filter(|x| x.bound).collect();
        let win = |x: &crate::db::Device| x.name.starts_with("Windows");
        match kind { "windows" => ds.iter().any(win), _ => ds.is_empty() || ds.iter().any(|x| !win(x)) }
    }).collect()
}
/// Рассылка о новой версии. Telegram пускает около 30 сообщений в секунду — шлём не быстрее.
fn announce(app: &Arc<App>, kind: &str) -> Result<usize, String> {
    let f = app.apps.get(kind).ok_or("Файла нет")?;
    // Об Android сообщаем один раз на версию, сколько бы сборок под разные процессоры ни прислали.
    let key = format!("announced_{}", if kind.starts_with("android") { "android" } else { kind });
    if app.db.lock().unwrap().get(&key) == f.version { return Err(format!("О версии {} уже сообщали", f.version)); }
    app.db.lock().unwrap().set(&key, &f.version)?;
    let who = audience(app, kind);
    let t = format!("Вышла новая версия LastCall {} — <b>{}</b>.\n\nПриложение само предложит обновиться, когда подключится. Можно и скачать здесь.", if kind == "windows" { "для Windows" } else { "для Android" }, f.version);
    let (a, kind, n) = (app.clone(), kind.to_string(), who.len());
    std::thread::spawn(move || for u in who { say(&a, u.tg, &t, vec![vec![b("Скачать", format!("app:{kind}"))]]); std::thread::sleep(Duration::from_millis(60)); });
    Ok(n)
}

/// Меню владельца.
fn admin(app: &Arc<App>, chat: i64, msg: i64, p: &[&str]) -> Result<(), String> {
    let n = |i: usize| p.get(i).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
    let now = time::now();
    match p[0] {
        "adm" => {
            app.tg.uploading.lock().unwrap().remove(&chat);
            let (users, waiting, income) = { let d = app.db.lock().unwrap(); (d.users().unwrap_or_default(), d.payments(Some("claimed"), 200).unwrap_or_default().len(), d.payments(Some("confirmed"), 2000).unwrap_or_default().iter().filter(|x| x.decided > now - 30 * DAY).map(|x| x.amount).sum::<i64>()) };
            let online = { let mut v: Vec<i64> = app.online.lock().unwrap().iter().map(|s| s.device).collect(); v.sort(); v.dedup(); v.len() };
            let paid = users.iter().filter(|u| !u.free && u.until > now).count();
            let soon = users.iter().filter(|u| !u.free && u.until > now && u.until < now + 3 * DAY).count();
            let mut t = format!("<b>Управление</b>\n\nКлиентов: {}, с подпиской: {paid}, бессрочных: {}\nСейчас в сети: {}\nПолучено за 30 дней: {}", users.len(), users.iter().filter(|u| u.free).count(), plural(online as i64, "устройство", "устройства", "устройств"), rub(income));
            if soon > 0 { t += &format!("\nЗаканчивается в ближайшие 3 дня: {soon}"); }
            let apps = app.apps.list();
            if !apps.is_empty() { t += "\n\nПриложения: "; t += &apps.iter().map(|f| format!("{} {}", crate::apps::title(&f.kind), f.version)).collect::<Vec<_>>().join(", "); }
            let k = vec![
                vec![b(if waiting > 0 { format!("💳 Оплаты на проверке: {waiting}") } else { "💳 Оплат на проверке нет".into() }, "pend")],
                vec![b("👥 Клиенты", "cl:0")],
                vec![b("⬆️ Загрузить обновление приложения", "up")],
                vec![b("Моё меню клиента", "home")],
            ];
            show(app, chat, msg, &t, k);
        }
        "pend" => { pending(app, chat); }
        "up" => {
            app.tg.uploading.lock().unwrap().insert(chat);
            let mut t = "<b>Загрузка обновления</b>\n\nПришлите сюда файл со страницы выпуска, как документ (скрепка → Файл):\n• <code>LastCall-Android.apk</code> — приложение для телефонов\n• <code>LastCall-Windows.exe</code> — для Windows\n• <code>LastCall-Admin.apk</code> — админка\n\nБот сам узнает, что это и какая версия, и предложит сообщить клиентам.".to_string();
            let apps = app.apps.list();
            if !apps.is_empty() { t += "\n\nСейчас: "; t += &apps.iter().map(|f| format!("{} {}", crate::apps::title(&f.kind), f.version)).collect::<Vec<_>>().join(", "); }
            show(app, chat, msg, &t, vec![vec![b("Отмена", "adm")]]);
        }
        "nt" => {
            let kind = p.get(1).copied().unwrap_or("");
            let sent = announce(app, kind)?;
            show(app, chat, msg, &format!("Сообщаю {}.", plural(sent as i64, "клиенту", "клиентам", "клиентам")), vec![vec![b("Управление", "adm")]]);
        }
        "cl" => {
            let page = n(1).max(0) as usize;
            let mut us = app.db.lock().unwrap().users()?;
            // Сначала те, у кого срок кончается раньше всех, бессрочные — в конце.
            us.sort_by_key(|u| if u.free { i64::MAX } else if u.until > now { u.until } else { i64::MAX - 1 - u.until.max(0) });
            const PER: usize = 8;
            let pages = us.len().div_ceil(PER).max(1);
            let page = page.min(pages - 1);
            let mut k: Keys = us.iter().skip(page * PER).take(PER).map(|u| {
                let st = if u.blocked { "заблокирован".to_string() } else if u.free { "бессрочно".into() } else if u.until > now { format!("до {}", time::date(u.until)) } else { "без подписки".into() };
                vec![b(format!("{} — {st}", u.name), format!("cu:{}", u.id))]
            }).collect();
            let mut nav = vec![];
            if page > 0 { nav.push(b("◀️", format!("cl:{}", page - 1))); }
            if page + 1 < pages { nav.push(b("▶️", format!("cl:{}", page + 1))); }
            if !nav.is_empty() { k.push(nav); }
            k.push(vec![b("Управление", "adm")]);
            show(app, chat, msg, &format!("<b>Клиенты</b> ({}), страница {} из {pages}", us.len(), page + 1), k);
        }
        "cu" | "cm" | "cs" | "cb" => {
            let id = n(1);
            {
                let d = app.db.lock().unwrap();
                match p[0] {
                    "cm" => { d.add_months(id, 1)?; }
                    "cs" => { d.shift(id, n(2))?; }
                    "cb" => { let u = d.user(id)?; d.edit_user(id, None, None, None, Some(!u.blocked))?; }
                    _ => {}
                }
            }
            if p[0] != "cu" { app.refresh(id); }
            let (u, ds) = { let d = app.db.lock().unwrap(); (d.user(id)?, d.devices(id).unwrap_or_default()) };
            let online: Vec<i64> = app.online.lock().unwrap().iter().map(|s| s.device).collect();
            let mut t = format!("<b>{}</b>", esc(&u.name));
            if !u.note.is_empty() { t += &format!(" {}", esc(&u.note)); }
            t += &format!("\n{}", status(&u));
            if u.balance != 0 { t += &format!("\nБаланс: {}", rub(u.balance)); }
            if !u.payer.is_empty() { t += &format!("\nПлатит как: {}", esc(&u.payer)); }
            for (i, x) in ds.iter().take(u.devices.max(1) as usize).enumerate() {
                t += &format!("\n{}. {}{}", i + 1, if !x.bound { "свободно".to_string() } else if x.name.is_empty() { "устройство".into() } else { esc(&x.name) }, if online.contains(&x.id) { " — в сети" } else { "" });
            }
            let mut k: Keys = vec![];
            if !u.free { k.push(vec![b("+1 месяц", format!("cm:{id}")), b("+7 дней", format!("cs:{id}:7")), b("−7 дней", format!("cs:{id}:-7"))]); }
            k.push(vec![b(if u.blocked { "Разблокировать" } else { "Заблокировать" }, format!("cb:{id}"))]);
            k.push(vec![b("« Клиенты", "cl:0"), b("Управление", "adm")]);
            show(app, chat, msg, &t, k);
        }
        _ => return Err("Кнопка устарела, нажмите /admin".into()),
    }
    Ok(())
}

fn help(app: &App, chat: i64) {
    let support = app.db.lock().unwrap().get("support");
    let mut t = "Как подключиться:\n1. /app — скачайте и установите приложение LastCall.\n2. /buy — оформите подписку, или попробуйте бесплатно в /start.\n3. /connect — получите ссылку и вставьте её в приложение.\n4. Нажмите в приложении «Подключить».".to_string();
    let mut k: Keys = vec![];
    if let Some(s) = support.strip_prefix('@') { t += "\n\nНе получается? Напишите в поддержку."; k.push(vec![b("Поддержка", format!("https://t.me/{s}"))]); }
    k.push(vec![b("Меню", "home")]);
    say(app, chat, &t, k);
}
fn pending(app: &App, chat: i64) {
    let list = app.db.lock().unwrap().payments(Some("claimed"), 50).unwrap_or_default();
    if list.is_empty() { return say(app, chat, "Оплат на проверке нет.", vec![]); }
    for p in list { if let Ok(u) = { let r = app.db.lock().unwrap().user(p.user); r } { say(app, chat, &request(app, &p, &u, ""), ask(p.id)); } }
}

fn ask(id: i64) -> Keys { vec![vec![b("Подтвердить", format!("ok:{id}")), b("Не пришло", format!("no:{id}"))]] }
fn request(app: &App, p: &Payment, u: &User, head: &str) -> String {
    let bad = app.db.lock().unwrap().payments(Some("rejected"), 500).unwrap_or_default().iter().filter(|x| x.user == u.id).count();
    let mut t = format!("{head}Оплата №{}\n<b>{}</b> от <b>{}</b>\n{} {}\n{}, {}", p.id, rub(p.amount), esc(if u.payer.is_empty() { "?" } else { &u.payer }), esc(&u.name), esc(&u.note), devices(p.devices), months(p.months));
    if p.from_balance > 0 { t += &format!("\nС баланса: {}", rub(p.from_balance)); }
    if p.credit { t += "\nДоступ открыт на время проверки"; }
    if bad > 0 { t += &format!("\nРаньше не приходило: {bad}"); }
    t
}
/// Решение владельца по заявке — из бота или из приложения. Возвращает текст для владельца.
pub fn decide(app: &Arc<App>, id: i64, ok: bool) -> Result<String, String> {
    let p = app.db.lock().unwrap().payment(id)?;
    if ok {
        let c = app.db.lock().unwrap().confirm(id)?;
        if c.already { return Ok(format!("Оплата №{id} уже была подтверждена")); }
        confirmed(app, &c);
        app.refresh(c.user.id);
        Ok(format!("Подтверждено: №{id}, {}, {}\nПодписка до {}", rub(p.amount), esc(&c.user.name), time::date(c.user.until)))
    } else {
        let u = app.db.lock().unwrap().reject(id)?;
        app.refresh(u.id);
        say(app, u.tg, &format!("Перевод на {} не нашёлся, поэтому подписка не продлена.\n\nЕсли вы платили, пришлите чек в поддержку.", rub(p.amount)), vec![vec![b("Меню", "home")]]);
        Ok(format!("Отклонено: №{id}, {}, {}", rub(p.amount), esc(&u.name)))
    }
}
pub fn confirmed(app: &App, c: &Confirmed) {
    let mut t = format!("Оплата подтверждена. Подписка до <b>{}</b>.", time::date(c.user.until));
    if c.bonus_days > 0 { t += &format!("\nПо приглашению добавили {}.", plural(c.bonus_days, "день", "дня", "дней")); }
    say(app, c.user.tg, &t, vec![vec![b("Подключить телефон", "dev")]]);
    if let Some(i) = &c.inviter { if c.inviter_days > 0 { say(app, i.tg, &format!("Ваш друг оплатил подписку. Вам добавили {}: подписка до {}.", plural(c.inviter_days, "день", "дня", "дней"), time::date(i.until)), vec![]); } }
}
pub fn refunded(app: &App, u: &User) { say(app, u.tg, &format!("Оплата возвращена на баланс: сейчас там {}.", rub(u.balance)), vec![]); }

/// Раз в минуту: напоминания о сроке и о непроверенных оплатах.
pub fn chores(app: &Arc<App>) {
    let (rem, nag, admins) = { let d = app.db.lock().unwrap(); d.sweep().ok(); (d.reminders().unwrap_or_default(), d.nagging().unwrap_or_default(), d.admins()) };
    let mut offline = vec![];
    for (u, days) in rem {
        let t = match days { -1 => "Подписка закончилась.".to_string(), 1 => format!("Подписка закончится завтра, {}.", time::date_time(u.until)), n => format!("Подписка закончится через {}, {}.", plural(n, "день", "дня", "дней"), time::date(u.until)) };
        if u.tg != 0 { say(app, u.tg, &t, vec![vec![b("Продлить", "buy")]]); } else { offline.push(format!("{} — {}", esc(&u.name), if days < 0 { "срок закончился".into() } else { format!("до {}", time::date(u.until)) })); }
    }
    for a in admins {
        if !offline.is_empty() { say(app, a, &format!("Клиенты без Telegram, которым пора продлить:\n{}", offline.join("\n")), vec![]); }
        for p in &nag { if let Ok(u) = { let r = app.db.lock().unwrap().user(p.user); r } { say(app, a, &request(app, p, &u, "Ждёт проверки. "), ask(p.id)); } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn words() {
        assert_eq!((months(1), months(3), months(12), months(21)), ("1 месяц".into(), "3 месяца".into(), "12 месяцев".into(), "21 месяц".into()));
        assert_eq!((rub(24963), rub(5000), rub(-5000)), ("249,63 ₽".into(), "50 ₽".into(), "-50 ₽".into()));
    }
}
