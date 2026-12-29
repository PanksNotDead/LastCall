//! API админки: HTTPS с собственным сертификатом (приложение проверяет его отпечаток), один адрес, JSON.
use crate::{db, tg, time, App};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use lastcall_core::{hex, unhex};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{atomic::{AtomicUsize, Ordering}, Arc};
use std::time::Duration;

pub fn admin_link(d: &db::Db, host: &str) -> String {
    let f = hex(ring::digest::digest(&ring::digest::SHA256, &unhex(&d.get("tls_cert")).unwrap_or_default()).as_ref());
    format!("lastcalladmin://{}", B64.encode(json!({"h": format!("{host}:{}", d.get("api_port")), "s": d.get("admin_secret"), "f": f}).to_string()))
}

pub fn serve(app: Arc<App>) {
    let (cert, key, port) = { let d = app.db.lock().unwrap(); (unhex(&d.get("tls_cert")).unwrap(), unhex(&d.get("tls_key")).unwrap(), d.get("api_port")) };
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key);
    #[allow(deprecated)]
    let cfg = Arc::new(rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert.into()], key.into()).expect("tls"));
    let l = match TcpListener::bind(format!("0.0.0.0:{port}")) { Ok(l) => l, Err(e) => return app.trouble(format!("API админки: {e}")) };
    let busy = Arc::new(AtomicUsize::new(0));
    for s in l.incoming().flatten() {
        if busy.fetch_add(1, Ordering::Relaxed) >= 8 { busy.fetch_sub(1, Ordering::Relaxed); continue; }
        let (a, c, b) = (app.clone(), cfg.clone(), busy.clone());
        std::thread::spawn(move || {
            s.set_read_timeout(Some(Duration::from_secs(10))).ok();
            s.set_write_timeout(Some(Duration::from_secs(10))).ok();
            if let Ok(t) = rustls::ServerConnection::new(c) { handle(&a, rustls::StreamOwned::new(t, s)); }
            b.fetch_sub(1, Ordering::Relaxed);
        });
    }
}
fn handle(app: &Arc<App>, mut s: impl Read + Write) {
    let mut b = vec![];
    let mut t = [0u8; 4096];
    let end = loop {
        if let Some(i) = b.windows(4).position(|w| w == b"\r\n\r\n") { break i + 4; }
        match s.read(&mut t) { Ok(n) if n > 0 && b.len() < 16_384 => b.extend(&t[..n]), _ => return }
    };
    let head = String::from_utf8_lossy(&b[..end]).to_string();
    let field = |k: &str| head.lines().find_map(|l| { let (a, v) = l.split_once(':')?; a.eq_ignore_ascii_case(k).then(|| v.trim().to_string()) }).unwrap_or_default();
    let len: usize = field("content-length").parse().unwrap_or(0);
    if len > 65_536 { return; }
    while b.len() < end + len { match s.read(&mut t) { Ok(n) if n > 0 => b.extend(&t[..n]), _ => return } }
    let secret = app.db.lock().unwrap().get("admin_secret");
    let given = field("authorization");
    // Сравниваем хеши: время сравнения не подсказывает секрет.
    let h = |x: &str| hex(ring::digest::digest(&ring::digest::SHA256, x.as_bytes()).as_ref());
    let (code, body) = if h(&given) != h(&format!("Bearer {secret}")) { std::thread::sleep(Duration::from_millis(500)); (403, json!({"error": "Доступ запрещён"})) } else {
        match serde_json::from_slice::<Value>(&b[end..end + len]).map_err(|e| e.to_string()).and_then(|v| op(app, &v)) { Ok(v) => (200, json!({"ok": v})), Err(e) => (400, json!({"error": e})) }
    };
    let body = body.to_string();
    write!(s, "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok();
    s.flush().ok();
}

fn op(app: &Arc<App>, v: &Value) -> Result<Value, String> {
    let n = |k: &str| v[k].as_i64().unwrap_or(0);
    let s = |k: &str| v[k].as_str();
    let id = n("id");
    let touch = |r: Value| { app.refresh(id); Ok(r) };
    let lock = || app.db.lock().unwrap();
    match s("op").unwrap_or("") {
        "state" => Ok(state(app)?),
        // Файл приложения целиком (для обновления админки): base64.
        "app_get" => { let f = app.apps.get(s("kind").unwrap_or("")).ok_or("Такого файла нет: пришлите его боту")?; Ok(json!({"version": f.version, "data": base64(&f.data)})) }
        "user_add" => { let u = lock().add_user(s("name").unwrap_or(""), 0, v["free"].as_bool().unwrap_or(false), 0)?; app.rooms_changed.ring(); Ok(json!(u)) }
        "user_edit" => { let u = lock().edit_user(id, s("name"), s("note"), v["free"].as_bool(), v["blocked"].as_bool())?; touch(json!(u)) }
        "user_devices" => { let u = lock().set_devices(id, n("devices"))?; touch(json!(u)) }
        "user_shift" => { let u = lock().shift(id, n("days"))?; touch(json!(u)) }
        "user_months" => { let u = lock().add_months(id, n("months"))?; touch(json!(u)) }
        "user_until" => { let u = lock().set_until(id, n("until"))?; touch(json!(u)) }
        "user_delete" => { lock().delete_user(id)?; touch(json!(true)) }
        "user_cash" => { let c = lock().cash(id, n("devices"), n("months"))?; tg::confirmed(app, &c); touch(json!(c.user)) }
        "user_balance" => { lock().balance(id, n("rubles") * 100, "владелец")?; touch(json!(true)) }
        "user_payer" => { lock().set_payer(id, s("payer").unwrap_or(""))?; Ok(json!(true)) }
        "user_unlock" => { lock().forget_hardware(id)?; Ok(json!(true)) }
        "user_tg" => { let name = app.tg.name(); if name.is_empty() { return Err("Сначала подключите бота в настройках".into()); } Ok(json!(format!("https://t.me/{name}?start=link_{}", lock().code(id)?))) }
        "device_link" => { let d = lock(); let x = d.device(id)?; let l = d.link(&x)?; Ok(json!({"link": l, "qr": qr(&l)?})) }
        "device_reset" => { let u = { let d = lock(); d.reset_device(id, true)?; d.device(id)?.user }; app.refresh(u); Ok(json!(true)) }
        "pay_confirm" => { tg::decide(app, id, true).map(|t| json!(t)) }
        "pay_reject" => { tg::decide(app, id, false).map(|t| json!(t)) }
        "pay_refund" => { let u = lock().refund(id)?; app.refresh(u.id); tg::refunded(app, &u); Ok(json!(u)) }
        "vk_login" => {
            let a = lastcall_core::vk::Account::login(s("token").unwrap_or(""), n("uid"), n("expires")).map_err(|e| e.to_string())?;
            // Прежний сеанс звонков того же человека сохраняем: он нужен для уже созданных звонков.
            app.set_account(Some(&a));
            app.rooms_changed.ring();
            Ok(json!(a.name))
        }
        "vk_logout" => { app.set_account(None); lock().set("rooms", "guest")?; Ok(json!(true)) }
        "rooms_mode" => { let m = s("mode").unwrap_or(""); if !["guest", "account"].contains(&m) { return Err("неизвестный режим".into()); } if m == "account" && !app.has_account() { return Err("Сначала войдите в VK".into()); } lock().set("rooms", m)?; Ok(json!(true)) }
        "settings" => {
            for (k, x) in v["set"].as_object().ok_or("нет настроек")? {
                let x = x.as_str().ok_or("значение должно быть строкой")?.trim();
                let known = db::SETTINGS.iter().find(|d| d.0 == k).ok_or("неизвестная настройка")?;
                if known.1.parse::<i64>().is_ok() && !x.parse::<i64>().is_ok_and(|n| (0..=100_000).contains(&n)) { return Err(format!("{k}: нужно целое число")); }
                if k == "price_first" && x == "0" { return Err("Цена не может быть нулевой".into()); }
                lock().set(k, x)?;
            }
            Ok(json!(true))
        }
        _ => Err("неизвестная команда".into()),
    }
}
fn state(app: &Arc<App>) -> Result<Value, String> {
    let on = app.online.lock().unwrap().clone();
    let acct = app.account();
    let d = app.db.lock().unwrap();
    let mut users = vec![];
    for u in d.users()? {
        let ds: Vec<Value> = d.devices(u.id)?.into_iter().map(|x| {
            let s = on.iter().find(|s| s.device == x.id);
            let mut j = json!(x);
            j["online"] = json!(s.is_some_and(|s| s.idle < 60));
            j["links"] = json!(s.map_or(0, |s| s.links));
            j["ready"] = json!(d.link(&x).is_ok());
            j
        }).collect();
        let mut j = json!(u);
        j["access"] = json!(u.access_until());
        j["active"] = json!(u.active());
        j["list"] = json!(ds);
        users.push(j);
    }
    let set: serde_json::Map<String, Value> = db::SETTINGS.iter().map(|(k, _)| (k.to_string(), json!(d.get(k)))).collect();
    let (up, all) = app.rooms_up();
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let mem = |k: &str, t: &str| t.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<i64>().ok()).unwrap_or(0) / 1024;
    let (mi, st) = (read("/proc/meminfo"), read("/proc/self/status"));
    Ok(json!({"now": time::now(), "users": users, "pending": d.payments(Some("claimed"), 100)?, "payments": d.payments(None, 100)?, "settings": set,
        "server": {"version": env!("CARGO_PKG_VERSION"), "rooms": up, "rooms_all": all, "vk_seen": app.vk_seen(), "load": read("/proc/loadavg").split(' ').next().unwrap_or(""), "mem_total": mem("MemTotal", &mi), "mem_free": mem("MemAvailable", &mi), "mem_self": mem("VmRSS", &st), "vk": acct.map(|a| json!({"name": a.name, "uid": a.uid, "expires": a.expires})), "rooms_mode": d.get("rooms"), "bot": app.tg.name(), "bot_admin": !d.admins().is_empty(), "admin_code": d.get("admin_code"), "log": app.log(), "apps": app.apps.list().iter().map(|f| json!({"kind": f.kind, "version": f.version, "size": f.data.len()})).collect::<Vec<_>>()}}))
}
fn qr(s: &str) -> Result<Vec<String>, String> {
    let q = qrcodegen::QrCode::encode_text(s, qrcodegen::QrCodeEcc::Low).map_err(|e| e.to_string())?;
    Ok((0..q.size()).map(|y| (0..q.size()).map(|x| if q.get_module(x, y) { '1' } else { '0' }).collect()).collect())
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 { o.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }); }
    }
    o
}
#[cfg(test)]
#[test]
fn encodes_base64() { assert_eq!((base64(b"Man"), base64(b"Ma"), base64(b"M")), ("TWFu".into(), "TWE=".into(), "TQ==".into())); }
