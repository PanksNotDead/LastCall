//! Сервер LastCall: звонки, обмен, база, бот и API админки в одной программе.
mod api;
mod apps;
mod db;
mod rooms;
mod tg;
mod time;

use lastcall_core::engine::{self, Cmd, Event, Handle, NewSession};
use lastcall_core::noise::{Responder, Welcome};
use lastcall_core::{hex, unhex, wire};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{atomic::{AtomicU64, Ordering}, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const NET: u32 = 0x0A4D_0000; // 10.77.0.0/16
const TUN: &str = "lastcall0";

#[derive(Default)]
pub struct Bell(Mutex<bool>, Condvar);
impl Bell {
    pub fn ring(&self) { *self.0.lock().unwrap() = true; self.1.notify_all(); }
    pub fn wait(&self, t: Duration) { let g = self.0.lock().unwrap(); let mut g = if *g { g } else { self.1.wait_timeout(g, t).unwrap().0 }; *g = false; }
}

pub struct App {
    pub db: Mutex<db::Db>,
    pub engine: Handle,
    pub private: [u8; 32],
    pub gate: rooms::Gate,
    pub rooms_changed: Bell,
    pub tg: tg::Tg,
    pub online: Mutex<Vec<engine::Stat>>,
    pub apps: apps::Apps,
    rooms: Mutex<HashMap<(i64, bool), bool>>,
    waits: Mutex<HashMap<u64, Sender<Event>>>,
    groups: AtomicU64,
    log: Mutex<VecDeque<(i64, String)>>,
    vk_seen: Mutex<i64>,
}
impl App {
    pub fn new_group(&self) -> u64 { self.groups.fetch_add(1, Ordering::Relaxed) + 1 }
    pub fn watch(&self, g: u64) -> Receiver<Event> { let (t, r) = std::sync::mpsc::channel(); self.waits.lock().unwrap().insert(g, t); r }
    pub fn unwatch(&self, g: u64) { self.waits.lock().unwrap().remove(&g); }
    pub fn trouble(&self, s: String) {
        let mut l = self.log.lock().unwrap();
        // Одинаковые сообщения подряд не копим.
        if l.back().is_some_and(|x| x.1 == s) { l.back_mut().unwrap().0 = time::now(); return; }
        eprintln!("{s}");
        l.push_back((time::now(), s));
        while l.len() > 60 { l.pop_front(); }
    }
    pub fn log(&self) -> Vec<(i64, String)> { self.log.lock().unwrap().iter().cloned().collect() }
    pub fn vk_ok(&self) { *self.vk_seen.lock().unwrap() = time::now(); }
    pub fn vk_seen(&self) -> i64 { *self.vk_seen.lock().unwrap() }
    pub fn set_room_state(&self, d: i64, video: bool, on: bool) { self.rooms.lock().unwrap().insert((d, video), on); }
    pub fn rooms_up(&self) -> (usize, usize) { let r = self.rooms.lock().unwrap(); (r.values().filter(|x| **x).count(), r.len()) }
    fn sid_of(&self, device: i64) -> Vec<u32> { self.online.lock().unwrap().iter().filter(|s| s.device == device).map(|s| s.sid).collect() }
    /// Сообщает приложению новые приглашения в звонки и срок.
    pub fn push_calls(&self, device: i64) {
        let w = { let d = self.db.lock().unwrap(); let Ok(x) = d.device(device) else { return }; let Ok(u) = d.user(x.user) else { return }; welcome(self, &u, &x) };
        for sid in self.sid_of(device) { self.engine.send(Cmd::Ctrl { sid, data: serde_json::json!({"welcome": w}).to_string().into_bytes() }); }
    }
    /// После любой правки клиента: обновить звонки, закрыть лишние подключения, сообщить срок.
    pub fn refresh(&self, user: i64) {
        self.rooms_changed.ring();
        let ds = self.db.lock().unwrap().devices(user).unwrap_or_default();
        for d in &ds {
            if self.db.lock().unwrap().still_allowed(d.id, &d.key) { self.push_calls(d.id); } else { for sid in self.sid_of(d.id) { self.kick(sid); } }
        }
        let known: Vec<_> = self.online.lock().unwrap().iter().map(|s| (s.device, s.sid)).collect();
        for (d, sid) in known { if self.db.lock().unwrap().device(d).is_err() { self.kick(sid); } }
    }
    fn kick(&self, sid: u32) { for _ in 0..3 { self.engine.send(Cmd::Ctrl { sid, data: br#"{"bye":true}"#.to_vec() }); } self.engine.send(Cmd::Close { sid }); }
}
fn welcome(app: &App, u: &db::User, d: &db::Device) -> Welcome {
    Welcome { err: String::new(), ip: std::net::Ipv4Addr::from(ip_of(d.id)).to_string(), dns: vec!["1.1.1.1".into(), "8.8.8.8".into()], until: u.access_until(), calls: vec![d.room_v.clone(), d.room_b.clone()], apps: app.apps.versions() }
}
fn ip_of(device: i64) -> u32 { NET + 1 + (device as u32 % 65_000) + 1 }

/// Принимает события цикла обмена: рукопожатия, просьбы о новых каналах, статистику.
fn events(app: Arc<App>, rx: Receiver<Event>) {
    let mut recent: VecDeque<(Vec<u8>, Vec<u8>)> = VecDeque::new();
    let mut times: HashMap<[u8; 32], u64> = HashMap::new();
    let mut counted: HashMap<u32, (u64, u64)> = HashMap::new();
    let mut flush = Instant::now();
    let mut budget = (Instant::now(), 0);
    let grown: Arc<Mutex<VecDeque<(std::net::SocketAddr, Option<Vec<u8>>)>>> = Default::default();
    while let Ok(ev) = rx.recv() {
        match ev {
            Event::Init { group, link, pkt } => {
                // Телефон шлёт одно рукопожатие во все каналы: отвечаем одинаково, сеанс создаём один раз.
                if let Some(r) = recent.iter().find(|r| r.0 == pkt) { app.engine.send(Cmd::Raw { group, link: Some(link), pkt: r.1.clone() }); continue; }
                if budget.0.elapsed() > Duration::from_secs(1) { budget = (Instant::now(), 0); }
                budget.1 += 1;
                if budget.1 > 40 { continue; }
                let Ok(r) = Responder::read(&app.private, &pkt) else { lastcall_core::trace!("рукопожатие не прочиталось, канал {group}"); continue };
                if times.get(&r.device).is_some_and(|t| r.hello.ts <= *t) { lastcall_core::trace!("старое рукопожатие"); continue; }
                lastcall_core::trace!("рукопожатие от устройства, канал {group}");
                times.insert(r.device, r.hello.ts);
                let res = app.db.lock().unwrap().hello(&r.device, &r.hello);
                let (w, who) = match res { Ok((u, d)) => (welcome(&app, &u, &d), Some(d)), Err(c) => (Welcome { err: c.into(), ..Default::default() }, None) };
                let mut sid = u32::from_be_bytes(lastcall_core::random());
                if sid == 0 { sid = 1; }
                let Ok((msg, keys)) = r.reply(sid, &w) else { continue };
                let out = wire::hs_packet(wire::PT_RESP, sid, &msg);
                if let Some(d) = who { app.engine.send(Cmd::Session(NewSession { keys, ip: ip_of(d.id), device: d.id, group })); }
                app.engine.send(Cmd::Raw { group, link: Some(link), pkt: out.clone() });
                recent.push_back((pkt, out));
                while recent.len() > 64 { recent.pop_front(); }
            }
            Event::Ctrl { sid, device, data } => {
                // Приложение скачивает обновление внутри туннеля: просит пачку кусков начиная со смещения.
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data) {
                    if let Some(kind) = v["get"].as_str() {
                        if let Some(f) = app.apps.get(kind) {
                            let (off, n) = (v["off"].as_u64().unwrap_or(0) as usize, v["n"].as_u64().unwrap_or(16).min(64) as usize);
                            for i in 0..n { let o = off + i * apps::CHUNK; if o >= f.data.len() { break; } app.engine.send(Cmd::Ctrl { sid, data: apps::chunk(kind, o, &f.data) }); }
                        }
                        continue;
                    }
                }
                // Телефону мало каналов: открываем ещё, ответ идёт внутри туннеля.
                // Под нагрузкой пакеты теряются, поэтому телефон повторяет просьбу: на повтор отвечаем тем же, каналы второй раз не открываем.
                let peers = rooms::peers(&data);
                let Some(key) = peers.first().copied() else { continue };
                let mut g = grown.lock().unwrap();
                match g.iter().find(|x: &&(std::net::SocketAddr, Option<Vec<u8>>)| x.0 == key) {
                    Some((_, Some(r))) => { app.engine.send(Cmd::Ctrl { sid, data: r.clone() }); continue; }
                    Some((_, None)) => continue,
                    None => { g.push_back((key, None)); while g.len() > 64 { g.pop_front(); } }
                }
                drop(g);
                let (a, gr) = (app.clone(), grown.clone());
                std::thread::spawn(move || {
                    let reply = |r: Vec<u8>| { for x in gr.lock().unwrap().iter_mut() { if x.0 == key { x.1 = Some(r.clone()); } } a.engine.send(Cmd::Ctrl { sid, data: r }); };
                    if a.online.lock().unwrap().iter().find(|s| s.sid == sid).is_some_and(|s| s.links >= 48) { return reply(br#"{"r":[]}"#.to_vec()); }
                    // Доступ берём во втором (видео) звонке: лишний участник в первом увёл бы его на видеосервер.
                    let room = a.db.lock().unwrap().device(device).map(|d| if d.room_b.is_empty() { d.room_v } else { d.room_b }).unwrap_or_default();
                    let j = match a.vk_join(&room) { Ok(j) => j, Err(e) => { a.trouble(format!("новые каналы для устройства {device}: {e}")); return reply(br#"{"r":[]}"#.to_vec()); } };
                    let (_, pairs) = a.relays(&j.turn, peers);
                    if pairs.is_empty() { a.trouble(format!("новые каналы для устройства {device}: ретранслятор не ответил")); }
                    reply(serde_json::json!({"r": pairs}).to_string().into_bytes());
                });
            }
            Event::Stats(v) => {
                if flush.elapsed() > Duration::from_secs(15) {
                    flush = Instant::now();
                    let d = app.db.lock().unwrap();
                    for s in &v {
                        let old = counted.insert(s.sid, (s.rx, s.tx)).unwrap_or((0, 0));
                        let (rx, tx) = (s.rx.saturating_sub(old.0), s.tx.saturating_sub(old.1));
                        if rx + tx > 0 { d.traffic(s.device, rx as i64, tx as i64).ok(); }
                        // Срок мог закончиться во время подключения.
                        let ok = d.device(s.device).is_ok_and(|x| d.still_allowed(s.device, &x.key));
                        if !ok { app.kick(s.sid); }
                    }
                    counted.retain(|k, _| v.iter().any(|s| s.sid == *k));
                }
                *app.online.lock().unwrap() = v;
            }
            Event::Tun(e) => { eprintln!("TUN: {e}"); std::process::exit(1); }
            Event::Relayed { group, .. } | Event::Ready { group } | Event::GroupDead { group, .. } => { if let Some(t) = app.waits.lock().unwrap().get(&group) { t.send(ev).ok(); } }
            Event::Resp { .. } => {}
        }
    }
}

fn sh(cmd: &str) -> bool { std::process::Command::new("sh").args(["-c", cmd]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success()) }
/// Адрес, выход в интернет и защита: клиенты не видят друг друга, сервер и почтовые порты.
fn network() -> Result<(), String> {
    if !sh(&format!("ip addr replace 10.77.0.1/16 dev {TUN} && ip link set {TUN} mtu {} txqueuelen 1000 up", wire::MTU)) { return Err("не удалось настроить интерфейс".into()); }
    if !sh("sysctl -qw net.ipv4.ip_forward=1") { return Err("не удалось включить пересылку".into()); }
    sh("sysctl -qw net.core.default_qdisc=fq net.ipv4.tcp_congestion_control=bbr");
    sh("sysctl -qw net.core.rmem_max=4194304 net.core.wmem_max=4194304");
    let rules = [
        ("nat", format!("POSTROUTING -s 10.77.0.0/16 ! -o {TUN} -j MASQUERADE")),
        ("mangle", format!("FORWARD -o {TUN} -p tcp --tcp-flags SYN,RST SYN -j TCPMSS --set-mss {}", wire::MTU - 40)),
        ("mangle", format!("FORWARD -i {TUN} -p tcp --tcp-flags SYN,RST SYN -j TCPMSS --set-mss {}", wire::MTU - 40)),
        ("filter", format!("INPUT -i {TUN} -j DROP")),
        ("filter", format!("FORWARD -o {TUN} -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT")),
        ("filter", format!("FORWARD -i {TUN} -j ACCEPT")),
        // Эти два должны стоять первыми, поэтому добавляются последними.
        ("filter", format!("FORWARD -i {TUN} -p tcp -m multiport --dports 25,465,587 -j DROP")),
        ("filter", format!("FORWARD -i {TUN} -d 10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16,100.64.0.0/10 -j DROP")),
    ];
    for (t, r) in rules {
        if sh(&format!("iptables -w -t {t} -C {r}")) { continue; }
        let (chain, rest) = r.split_once(' ').unwrap();
        if !sh(&format!("iptables -w -t {t} -I {chain} 1 {rest}")) { return Err(format!("iptables: правило не добавлено: {r}")); }
    }
    Ok(())
}

fn setup(db: &db::Db) -> Result<[u8; 32], String> {
    if db.get("private_key").is_empty() {
        let (k, p) = lastcall_core::noise::keypair();
        db.set("private_key", &hex(&k))?;
        db.set("public_key", &hex(&p))?;
        db.set("admin_secret", &hex(&lastcall_core::random::<24>()))?;
        db.set("admin_code", &hex(&lastcall_core::random::<8>()))?;
        db.set("api_port", &(20000 + u16::from_be_bytes(lastcall_core::random()) as u32 % 30000).to_string())?;
        let c = rcgen::generate_simple_self_signed(vec!["lastcall".to_string()]).map_err(|e| e.to_string())?;
        db.set("tls_cert", &hex(c.cert.der()))?;
        db.set("tls_key", &hex(&c.signing_key.serialize_der()))?;
    }
    unhex(&db.get("private_key")).and_then(|k| k.try_into().ok()).ok_or("ключ сервера повреждён".into())
}

fn main() {
    unsafe { libc::umask(0o077); }
    let a: Vec<String> = std::env::args().skip(1).collect();
    let path = std::env::var("LASTCALL_DB").unwrap_or("/var/lib/lastcall/lastcall.db".into());
    let r = match a.first().map(|s| s.as_str()) {
        Some("run") => run(&path),
        Some("admin-link") => db::Db::open(&path).and_then(|d| { setup(&d)?; println!("{}", api::admin_link(&d, a.get(1).map_or("", |s| s))); Ok(()) }),
        Some("api-port") => db::Db::open(&path).and_then(|d| { setup(&d)?; println!("{}", d.get("api_port")); Ok(()) }),
        Some("backup") => db::Db::open(&path).and_then(|d| d.backup(&format!("{}/backup-{}.db", std::path::Path::new(&path).parent().map_or(".".into(), |p| p.display().to_string()), time::now()))),
        Some("probe") => probe(),
        _ => Err("команды: run | admin-link <адрес сервера> | api-port | backup | probe".into()),
    };
    if let Err(e) = r { eprintln!("Ошибка: {e}"); std::process::exit(1); }
}

/// Проверяет с этого сервера, что VK создаёт звонок и соединяет два ретранслятора между собой.
fn probe() -> Result<(), String> {
    use lastcall_core::vk;
    println!("1. Создаю звонок…");
    let a = vk::create().map_err(|e| e.to_string())?;
    let hash = lastcall_core::link::call_hash(&a.link).ok_or("непонятное приглашение")?;
    println!("   готово. Захожу в него вторым участником…");
    let b = vk::join(&hash).map_err(|e| e.to_string())?;
    println!("   готово. Ретрансляторы: {}", b.turn.hosts().join(", "));
    println!("2. Соединяю два ретранслятора VK между собой (режим В)…");
    let (etx, erx) = std::sync::mpsc::channel();
    let (e, h) = engine::new(true, etx).map_err(|e| e.to_string())?;
    std::thread::spawn(move || e.run());
    let get = |g: u64, h: &Handle, c: &lastcall_core::turn::Creds, peers: Vec<std::net::SocketAddr>, n: usize| -> Result<Vec<std::net::SocketAddr>, String> {
        h.send(Cmd::Relays { group: g, servers: rooms::resolve(&c.hosts()), creds: c.clone(), count: n, peers });
        while let Ok(ev) = erx.recv_timeout(Duration::from_secs(8)) { match ev { Event::Relayed { group, addrs } if group == g => return Ok(addrs.iter().map(|x| x.1).collect()), Event::GroupDead { group, why } if group == g => return Err(why), _ => {} } }
        Err("ретранслятор не ответил".into())
    };
    let ra = get(1, &h, &a.turn, vec![], 1)?;
    let rb = get(2, &h, &b.turn, ra.clone(), 1)?;
    h.send(Cmd::Bind { group: 1, pairs: vec![(ra[0], rb[0])] });
    let end = Instant::now() + Duration::from_secs(10);
    let mut sent = Instant::now() - Duration::from_secs(9);
    while Instant::now() < end {
        if sent.elapsed() > Duration::from_millis(500) { sent = Instant::now(); h.send(Cmd::Raw { group: 1, link: None, pkt: wire::hs_packet(wire::PT_INIT, 1, b"probe") }); }
        match erx.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Init { group: 2, pkt, .. }) if pkt == b"probe" => { println!("   работает: пакет прошёл через оба ретранслятора.\n\nРежим В на этом сервере доступен."); return Ok(()); }
            Ok(Event::GroupDead { why, .. }) => return Err(format!("VK отклонил соединение: {why}. Режим В не работает, останется режим Б")),
            _ => {}
        }
    }
    Err("пакет не дошёл: VK не соединяет ретрансляторы между собой. Режим В не работает, останется режим Б".into())
}

/// Сервер останавливают (обновление, перезапуск): сперва вежливо выходим из звонков. Иначе VK ещё пару минут
/// считает нас участником, вернувшийся сервер становится третьим, и звонок уходит на видеосервер.
pub static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn on_term(_: libc::c_int) { STOPPING.store(true, std::sync::atomic::Ordering::Relaxed); lastcall_core::sfu::QUIT.store(true, std::sync::atomic::Ordering::Relaxed); }

fn run(path: &str) -> Result<(), String> {
    unsafe { libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t); libc::signal(libc::SIGINT, on_term as *const () as libc::sighandler_t); }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if STOPPING.load(std::sync::atomic::Ordering::Relaxed) { std::thread::sleep(std::time::Duration::from_secs(3)); std::process::exit(0); }
    });
    if let Some(d) = std::path::Path::new(path).parent() { std::fs::create_dir_all(d).ok(); }
    let d = db::Db::open(path)?;
    let private = setup(&d)?;
    let (etx, erx) = std::sync::mpsc::channel();
    let (eng, handle) = engine::new(true, etx).map_err(|e| e.to_string())?;
    let tun = lastcall_core::sys::open_tun(TUN).map_err(|e| format!("TUN: {e}"))?;
    if std::env::var_os("LASTCALL_NO_NAT").is_none() { network()?; }
    handle.send(Cmd::Tun(tun));
    let app = Arc::new(App { db: Mutex::new(d), engine: handle, private, gate: Default::default(), rooms_changed: Default::default(), tg: tg::Tg::default(), online: Mutex::new(vec![]), apps: apps::Apps::open(path), rooms: Mutex::new(HashMap::new()), waits: Mutex::new(HashMap::new()), groups: AtomicU64::new(0), log: Mutex::new(VecDeque::new()), vk_seen: Mutex::new(0) });
    let go = |name: &str, f: Box<dyn FnOnce() + Send>| { std::thread::Builder::new().name(name.into()).spawn(f).expect("thread"); };
    let a = app.clone();
    go("events", Box::new(move || events(a, erx)));
    let a = app.clone();
    go("rooms", Box::new(move || rooms::supervise(a)));
    let a = app.clone();
    go("bot", Box::new(move || tg::poll(a)));
    let a = app.clone();
    go("clock", Box::new(move || loop { std::thread::sleep(Duration::from_secs(60)); tg::chores(&a); }));
    let a = app.clone();
    go("api", Box::new(move || api::serve(a)));
    // Сбой в одном звонке остаётся в своём потоке. Без главных потоков работать нельзя: выходим, systemd запустит заново.
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        old(i);
        if !matches!(std::thread::current().name(), Some("room") | Some("signal") | None) { std::process::exit(70); }
    }));
    println!("LastCall работает");
    eng.run();
    Ok(())
}
