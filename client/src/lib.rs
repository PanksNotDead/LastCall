//! Клиент: подключается к звонку, держит туннель, переключает режимы. Android управляет им через `jni.rs`.
#[cfg(unix)]
mod jni;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use lastcall_core::engine::{self, Cmd, Event, Handle, NewSession, Stat};
use lastcall_core::link::Access;
use lastcall_core::noise::{Hello, Initiator, Keys, Note, Welcome};
use lastcall_core::signal::{self, Signal};
use lastcall_core::turn::Creds;
use lastcall_core::{sfu, unhex, unix_ms, vk, wire};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{SocketAddr, ToSocketAddrs};
use lastcall_core::sys::{Pipe, Tun};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[derive(Deserialize, Clone)]
pub struct Config {
    pub link: String,
    /// Закрытый ключ устройства, hex.
    pub key: String,
    #[serde(default)] pub hw: String,
    #[serde(default)] pub name: String,
    /// Приглашения, полученные от сервера позже ссылки.
    #[serde(default)] pub calls: Vec<String>,
    /// "auto", "relay" (режим В) или "video" (режим Б).
    #[serde(default)] pub mode: String,
    /// Свой аккаунт VK, если клиент вошёл.
    #[serde(default)] pub vk: Option<vk::Account>,
}
/// Состояние для приложения.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Status {
    Connecting { step: String },
    Connected { mode: String, #[serde(flatten)] w: Welcome },
    /// Изменились срок или приглашения.
    Update { #[serde(flatten)] w: Welcome },
    Traffic { rx: u64, tx: u64, links: usize, rtt: u32 },
    Waiting { why: String, secs: u64 },
    /// Повторять бесполезно: нужна оплата или новая ссылка.
    Denied { code: String },
    /// Обновился сеанс аккаунта VK: сохранить. Пустой — вход устарел.
    Account { vk: Option<vk::Account> },
    /// Скачивание обновления через туннель.
    Download { kind: String, done: u64, total: u64 },
    Downloaded { kind: String, path: String },
    DownloadFailed { kind: String, why: String },
    Stopped,
}
enum In { Engine(Event), Tun(Tun), Network, Stop, VideoUp, VideoDown(String), Joined((Result<vk::Join, vk::Error>, Option<vk::Account>)), Download(String, String) }

/// Кусок файла приходит внутри туннеля. Просим пачками, недостающее просим ещё раз.
const PIECE: usize = 1000;
struct Dl { kind: String, path: String, info: Option<lastcall_core::noise::AppInfo>, buf: Vec<u8>, have: Vec<bool>, got: usize, asked: usize, at: Instant, shown: Instant }
impl Dl {
    fn new(kind: String, path: String) -> Dl { Dl { kind, path, info: None, buf: vec![], have: vec![], got: 0, asked: 0, at: Instant::now() - Duration::from_secs(10), shown: Instant::now() } }
    fn first_missing(&self) -> usize { self.have.iter().position(|h| !h).unwrap_or(self.have.len()) }
}

pub struct Client { tx: Sender<In>, status: std::sync::Mutex<Receiver<Status>> }
impl Client {
    pub fn start(cfg: Config) -> Result<Self, String> {
        let access = Access::decode(&cfg.link)?;
        let key = unhex(&cfg.key).filter(|k| k.len() == 32).ok_or("ключ устройства повреждён")?;
        let (tx, rx) = std::sync::mpsc::channel();
        let (stx, srx) = std::sync::mpsc::channel();
        let (etx, erx) = std::sync::mpsc::channel();
        let (eng, h) = engine::new(false, etx).map_err(|e| e.to_string())?;
        std::thread::Builder::new().name("engine".into()).spawn(move || eng.run()).map_err(|e| e.to_string())?;
        let t = tx.clone();
        std::thread::spawn(move || while let Ok(e) = erx.recv() { if t.send(In::Engine(e)).is_err() { break; } });
        let calls = if cfg.calls.len() == 2 { cfg.calls.clone() } else { access.c.clone() };
        let mut c = Control { cfg, access, key, calls, tx: tx.clone(), rx, out: stx, h, group: 0, sid: 0, groups: vec![], creds: None, sig: None, tun_ip: String::new(), stop: false, changed: false, last: Stat::default(), base: (0, 0), apps: Default::default(), dl: None };
        std::thread::Builder::new().name("control".into()).spawn(move || { c.run(); c.h.send(Cmd::Stop); c.say(Status::Stopped); }).map_err(|e| e.to_string())?;
        Ok(Client { tx, status: std::sync::Mutex::new(srx) })
    }
    pub fn next(&self, wait: Duration) -> Option<Status> { self.status.lock().unwrap().recv_timeout(wait).ok() }
    pub fn set_tun(&self, fd: Tun) { self.tx.send(In::Tun(fd)).ok(); }
    pub fn network_changed(&self) { self.tx.send(In::Network).ok(); }
    pub fn stop(&self) { self.tx.send(In::Stop).ok(); }
    /// Скачать файл приложения с сервера через туннель (вид из `apps` в приветствии) и сохранить в `path`.
    pub fn download(&self, kind: &str, path: &str) { self.tx.send(In::Download(kind.into(), path.into())).ok(); }
}

/// Сколько каналов открываем сразу и сколько самое большее. Один гостевой доступ VK — до десяти каналов.
const BATCH: usize = 10;
const MAX_LINKS: usize = 30;

struct Control {
    cfg: Config, access: Access, key: Vec<u8>, calls: Vec<String>,
    tx: Sender<In>, rx: Receiver<In>, out: Sender<Status>, h: Handle,
    group: u64, sid: u32, groups: Vec<u64>, creds: Option<(Creds, i64)>,
    /// Пока идёт связь, телефон остаётся участником звонка.
    sig: Option<Signal>,
    tun_ip: String, stop: bool, changed: bool, last: Stat, base: (u64, u64),
    /// Что можно скачать с сервера, и идущее скачивание.
    apps: std::collections::BTreeMap<String, lastcall_core::noise::AppInfo>, dl: Option<Dl>,
}
enum Fail { Retry(String), Denied(String) }
impl From<String> for Fail { fn from(s: String) -> Self { Fail::Retry(s) } }
impl From<vk::Error> for Fail { fn from(s: vk::Error) -> Self { Fail::Retry(s.to_string()) } }

impl Control {
    fn say(&self, s: Status) { self.out.send(s).ok(); }
    fn step(&self, s: &str) { self.say(Status::Connecting { step: s.into() }); }

    fn run(&mut self) {
        let mut prefer_video = self.cfg.mode == "video";
        let mut tries = 0u32;
        while !self.stop {
            self.changed = false;
            // «Только ретрансляторы»: если сервер дважды не нашёлся в звонке, он, скорее всего, завёл новый
            // (VK перевёл старый на видеосервер). Узнать новый можно только у самого сервера — заходим разок
            // через видеозвонок, берём свежий список звонков и возвращаемся к ретрансляторам.
            let refresh = self.cfg.mode == "relay" && tries == 2;
            let order: &[bool] = match self.cfg.mode.as_str() { "relay" if refresh => &[false, true], "relay" => &[false], "video" => &[true], _ if prefer_video => &[true, false], _ => &[false, true] };
            let mut why = String::new();
            let mut up = None;
            for &video in order {
                match if video { self.video() } else { self.relay() } {
                    Ok(w) => { up = Some((video, w)); break; }
                    Err(Fail::Denied(code)) => { self.clear(); self.say(Status::Denied { code }); return; }
                    Err(Fail::Retry(e)) => { why = e; self.clear(); }
                }
                if self.stop { return; }
                if self.changed { break; }
            }
            if let Some((video, w)) = up {
                if video && self.cfg.mode == "relay" {
                    let before = self.calls.clone();
                    self.learn(&w);
                    self.clear();
                    if self.calls != before { tries = 0; self.step("Сервер сменил звонок, входим в новый"); } else { tries += 1; }
                    continue;
                }
                tries = 0;
                // Рабочий режим пробуем первым и в следующий раз.
                prefer_video = video;
                self.learn(&w);
                self.say(Status::Connected { mode: if video { "video" } else { "relay" }.into(), w });
                let since = Instant::now();
                match self.hold(video) { Ok(()) => {} Err(Fail::Denied(code)) => { self.clear(); self.say(Status::Denied { code }); return; } Err(Fail::Retry(e)) => why = e }
                self.clear();
                if since.elapsed() > Duration::from_secs(1800) { prefer_video = self.cfg.mode == "video"; }
                if self.stop { return; }
                self.step(if why.is_empty() { "Восстанавливаем связь" } else { &why });
                continue;
            }
            if self.changed { tries = 0; continue; }
            tries += 1;
            let secs = (2u64 << tries.min(5)).min(60);
            self.say(Status::Waiting { why, secs });
            let end = Instant::now() + Duration::from_secs(secs);
            while !self.stop && !self.changed { if let Err(true) = self.turn(end) { break; } }
        }
    }
    /// Аккаунт мог обновиться в другом потоке: запоминаем и сообщаем приложению.
    fn account(&mut self, a: Option<vk::Account>) {
        if a != self.cfg.vk { self.cfg.vk = a.clone(); self.say(Status::Account { vk: a }); }
    }
    fn learn(&mut self, w: &Welcome) {
        if w.calls.len() == 2 && w.calls.iter().all(|c| !c.is_empty()) { self.calls = w.calls.clone(); }
        if !w.apps.is_empty() { self.apps = w.apps.clone(); self.apps_changed(); }
    }
    /// Скачивание узнало размер файла (или файла на сервере нет).
    fn apps_changed(&mut self) {
        let Some(d) = self.dl.as_mut() else { return };
        if d.info.is_some() || self.apps.is_empty() { return; }
        match self.apps.get(&d.kind) {
            Some(i) => { let n = (i.size as usize).div_ceil(PIECE); d.info = Some(i.clone()); d.buf = vec![0; i.size as usize]; d.have = vec![false; n]; }
            None => { let k = d.kind.clone(); self.dl = None; self.say(Status::DownloadFailed { kind: k, why: "на сервере нет этого файла".into() }); }
        }
    }
    /// Просит у сервера следующие куски; повторяет, если ответ потерялся.
    fn fetch(&mut self) {
        let Some(d) = self.dl.as_mut() else { return };
        if d.info.is_none() || self.sid == 0 { return; }
        let n = d.have.len();
        let first = d.first_missing();
        // Полторы секунды ничего не приходит — просим заново с первого недостающего.
        if d.at.elapsed() > Duration::from_millis(1500) { lastcall_core::trace!("скачивание: застряло на {first}, получено {}, запрошено до {}", d.got, d.asked); d.asked = first; d.at = Instant::now(); }
        // Впереди не больше 96 кусков без ответа, чтобы не захлестнуть каналы.
        while d.asked < n && d.asked < first + 96 {
            let want = 32.min(n - d.asked);
            self.h.send(Cmd::Ctrl { sid: self.sid, data: json!({"get": d.kind, "off": d.asked * PIECE, "n": want}).to_string().into_bytes() });
            d.asked += want;
        }
    }
    /// Пришёл кусок файла.
    fn piece(&mut self, data: &[u8]) {
        let Some(d) = self.dl.as_mut() else { return };
        let Some(&kl) = data.get(1) else { return };
        let (kind, rest) = (&data[2..(2 + kl as usize).min(data.len())], data.get(2 + kl as usize..).unwrap_or(&[]));
        if kind != d.kind.as_bytes() || rest.len() < 4 || d.info.is_none() { return; }
        let off = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        let body = &rest[4..];
        let i = off / PIECE;
        if off % PIECE != 0 || i >= d.have.len() || d.have[i] || off + body.len() > d.buf.len() { return; }
        d.buf[off..off + body.len()].copy_from_slice(body);
        d.have[i] = true;
        d.got += 1;
        d.at = Instant::now();
        let (total, done) = (d.buf.len() as u64, (d.got * PIECE).min(d.buf.len()) as u64);
        if d.got < d.have.len() {
            if d.shown.elapsed() > Duration::from_millis(300) { d.shown = Instant::now(); let k = d.kind.clone(); self.say(Status::Download { kind: k, done, total }); }
            return self.fetch();
        }
        let d = self.dl.take().unwrap();
        let ok = d.info.as_ref().is_some_and(|i| lastcall_core::sha256(&d.buf) == i.sha256);
        let r = if !ok { Err("файл пришёл с ошибкой, попробуйте ещё раз".to_string()) } else { std::fs::write(&d.path, &d.buf).map_err(|e| format!("не удалось сохранить: {e}")) };
        self.say(match r { Ok(()) => Status::Downloaded { kind: d.kind, path: d.path }, Err(why) => Status::DownloadFailed { kind: d.kind, why } });
    }

    /// Одно событие до срока. Err(true) — срок вышел.
    fn turn(&mut self, end: Instant) -> Result<Option<In>, bool> {
        match self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(In::Stop) => { self.stop = true; Err(false) }
            Ok(In::Network) => { self.changed = true; Err(false) }
            Ok(In::Tun(fd)) => { self.h.send(Cmd::Tun(fd)); Ok(None) }
            // Скачается, как только будет связь с сервером.
            Ok(In::Download(kind, path)) => { self.dl = Some(Dl::new(kind, path)); self.apps_changed(); Ok(None) }
            Ok(x) => Ok(Some(x)),
            Err(RecvTimeoutError::Timeout) => Err(true),
            Err(RecvTimeoutError::Disconnected) => { self.stop = true; Err(false) }
        }
    }
    fn wait<T>(&mut self, secs: u64, late: &str, mut f: impl FnMut(&mut Self, In) -> Option<Result<T, String>>) -> Result<T, Fail> {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            match self.turn(end) {
                Ok(Some(x)) => if let Some(r) = f(self, x) { return r.map_err(Fail::Retry); },
                Ok(None) => {}
                Err(true) => return Err(Fail::Retry(late.into())),
                Err(false) => return Err(Fail::Retry("сеть изменилась".into())),
            }
        }
    }
    fn clear(&mut self) {
        for g in self.groups.drain(..) { self.h.send(Cmd::Drop { group: g }); }
        self.sig = None;
        self.sid = 0;
    }
    fn new_group(&mut self) -> u64 { self.group += 1; self.groups.push(self.group); self.group }

    /// Входит в звонок и ждёт, пока в нём окажется сервер.
    fn enter(&mut self, hash: &str) -> Result<(vk::Join, Signal, Value, Vec<String>), Fail> {
        self.step("Входим в звонок");
        // Запрос к VK может длиться секунды; кнопка «Отключить» при этом должна работать.
        let (t, h) = (self.tx.clone(), hash.to_string());
        let acct = self.cfg.vk.clone();
        std::thread::spawn(move || { t.send(In::Joined(join_room(&h, acct))).ok(); });
        let j = match self.wait(40, "VK не отвечает", |c, x| match x { In::Joined((r, a)) => { c.account(a); Some(r.map_err(|e| e.to_string())) } _ => None }) {
            // Без входа в VK повторять бесполезно: приложение попросит войти.
            Err(Fail::Retry(e)) if e == vk::Error::NeedAccount.to_string() => return Err(Fail::Denied("need_vk".into())),
            Err(Fail::Retry(e)) if e == vk::Error::Auth.to_string() => return Err(Fail::Denied("vk_auth".into())),
            r => r?,
        };
        let mut s = Signal::connect(&j.endpoint, &j.peer, j.vk)?;
        let end = Instant::now() + Duration::from_secs(15);
        let mut hello = None;
        let mut people = vec![];
        while Instant::now() < end {
            if let Some(v) = s.next(Duration::from_millis(300))? {
                if v["notification"] == "connection" { people = signal::others(&v, &s.me); hello = Some(v); }
                else if v["notification"] == "participant-joined" { people.extend(signal::id(&v["participantId"]).filter(|p| *p != s.me)); }
            }
            if !people.is_empty() { if let Some(h) = hello { return Ok((j, s, h, people)); } }
            while let Ok(x) = self.rx.try_recv() { match x { In::Stop => { self.stop = true; return Err(Fail::Retry(String::new())); } In::Network => { self.changed = true; return Err(Fail::Retry(String::new())); } In::Tun(fd) => self.h.send(Cmd::Tun(fd)), _ => {} } }
        }
        Err(Fail::Retry("сервера нет в звонке".into()))
    }

    /// Режим «В»: каждая сторона берёт ретрансляторы звонка, пакеты ходят между ними.
    fn relay(&mut self) -> Result<Welcome, Fail> {
        let hash = self.calls[0].clone();
        let (j, mut s, _, people) = self.enter(&hash)?;
        self.creds = Some((j.turn.clone(), j.expires));
        self.step("Открываем каналы");
        let (g, own) = self.allocate(&j.turn, BATCH)?;
        let server = unhex(&self.access.k).unwrap();
        let ask = json!({"r": own}).to_string();
        let mut notes = vec![];
        for p in people.iter().take(4) {
            let (n, m) = Note::ask(&server, ask.as_bytes())?;
            s.whisper(p, &B64.encode(m));
            notes.push((p.clone(), n));
        }
        let end = Instant::now() + Duration::from_secs(12);
        let pairs = 'x: loop {
            if Instant::now() > end { return Err(Fail::Retry("сервер не ответил в звонке".into())); }
            let Some(v) = s.next(Duration::from_millis(300))? else { continue };
            let Some((_, t)) = signal::whispered(&v) else { continue };
            let Ok(m) = B64.decode(t) else { continue };
            for (_, n) in notes.iter_mut() {
                if let Ok(a) = n.open(&m) {
                    let a: Value = serde_json::from_slice(&a).unwrap_or(Value::Null);
                    if let Some(e) = a["e"].as_str() { return Err(Fail::Retry(e.into())); }
                    break 'x pairs(&a);
                }
            }
        };
        self.h.send(Cmd::Bind { group: g, pairs });
        self.wait(8, "ретрансляторы VK не соединились", |_, x| match x { In::Engine(Event::Ready { group }) if group == g => Some(Ok(())), In::Engine(Event::GroupDead { group, why }) if group == g => Some(Err(why)), _ => None })?;
        let w = self.handshake(g)?;
        // Адреса обменяны, ретрансляторы работают и без нас в звонке. Выходим сразу: если телефон потом
        // потеряет сеть, в звонке не останется «призрака», из-за которого VK переводит звонок на видеосервер.
        drop(s);
        Ok(w)
    }
    fn allocate(&mut self, c: &Creds, count: usize) -> Result<(u64, Vec<SocketAddr>), Fail> {
        let servers: Vec<SocketAddr> = c.hosts().iter().filter_map(|h| h.to_socket_addrs().ok()?.find(|a| a.is_ipv4())).collect();
        if servers.is_empty() { return Err(Fail::Retry("адрес ретранслятора не найден".into())); }
        let g = self.new_group();
        self.h.send(Cmd::Relays { group: g, servers, creds: c.clone(), count, peers: vec![] });
        let own = self.wait(8, "ретранслятор VK не отвечает", |_, x| match x { In::Engine(Event::Relayed { group, addrs }) if group == g => Some(Ok(addrs.into_iter().map(|a| a.1).collect::<Vec<_>>())), In::Engine(Event::GroupDead { group, why }) if group == g => Some(Err(why)), _ => None })?;
        Ok((g, own))
    }

    /// Режим «Б»: данные внутри видеодорожки через видеосервер звонка.
    fn video(&mut self) -> Result<Welcome, Fail> {
        let hash = self.calls[1].clone();
        let (_, mut s, hello, people) = self.enter(&hash)?;
        self.step("Включаем видеосвязь");
        sfu::wait_server(&mut s, &hello, Instant::now() + Duration::from_secs(20))?;
        let (ours, theirs) = Pipe::pair().map_err(|e| e.to_string())?;
        let g = self.new_group();
        let (t, t2, h) = (self.tx.clone(), self.tx.clone(), self.h.clone());
        let mut ours = Some(ours);
        std::thread::spawn(move || {
            let why = sfu::run(s, people, theirs, false, move || if let Some(s) = ours.take() { h.send(Cmd::Video { group: g, sock: s, rate: sfu::START_RATE }); t.send(In::VideoUp).ok(); });
            t2.send(In::VideoDown(why)).ok();
        });
        self.wait(40, "видеосвязь не установилась", |_, x| match x { In::VideoUp => Some(Ok(())), In::VideoDown(e) => Some(Err(e)), _ => None })?;
        self.handshake(g)
    }

    fn handshake(&mut self, g: u64) -> Result<Welcome, Fail> {
        self.step("Проверяем доступ");
        let hello = Hello { ts: unix_ms(), token: self.access.t.clone(), hw: self.cfg.hw.clone(), name: self.cfg.name.clone() };
        let (init, m) = Initiator::start(&self.key, &unhex(&self.access.k).unwrap(), &hello)?;
        let pkt = wire::hs_packet(wire::PT_INIT, 0, &m);
        let mut init = Some(init);
        for _ in 0..12 {
            self.h.send(Cmd::Raw { group: g, link: None, pkt: pkt.clone() });
            let r = self.wait(1, "", |_, x| match x { In::Engine(Event::Resp { pkt }) => Some(Ok(Ok(pkt))), In::VideoDown(e) => Some(Ok(Err(e))), In::Engine(Event::GroupDead { group, why }) if group == g => Some(Ok(Err(why))), _ => None });
            match r {
                Ok(Ok(p)) => {
                    let (w, keys): (Welcome, Keys) = init.take().unwrap().finish(&p)?;
                    if !w.err.is_empty() { return Err(Fail::Denied(w.err)); }
                    self.sid = keys.sid;
                    self.base = (self.base.0 + self.last.rx, self.base.1 + self.last.tx);
                    self.last = Stat::default();
                    self.h.send(Cmd::Session(NewSession { ip: engine::ip(&w.ip), keys, device: 0, group: g }));
                    self.tun_ip = w.ip.clone();
                    return Ok(w);
                }
                Ok(Err(e)) => return Err(Fail::Retry(e)),
                Err(e) if self.stop || self.changed => return Err(e),
                Err(_) => {}
            }
        }
        Err(Fail::Retry("сервер не отвечает через звонок".into()))
    }

    /// Держит связь. Ok — просили остановиться или сеть сменилась.
    fn hold(&mut self, video: bool) -> Result<(), Fail> {
        let mut busy = 0;
        let mut calm = Instant::now();
        // Новая партия каналов: сначала получаем доступ, потом адреса сервера.
        let mut growing: Option<(u64, Instant)> = None;
        // Просьба о каналах и когда её последний раз отправили: под нагрузкой она или ответ теряются.
        let mut asked: Option<(Vec<u8>, Instant, u32)> = None;
        let mut joining = false;
        let mut grow_after = Instant::now();
        let mut silent = 0;
        loop {
            self.fetch();
            let x = match self.turn(Instant::now() + if self.dl.is_some() { Duration::from_millis(300) } else { Duration::from_secs(5) }) {
                Ok(Some(x)) => x,
                Ok(None) | Err(true) => continue,
                Err(false) => return Ok(()),
            };
            match x {
                In::VideoDown(e) if video => return Err(Fail::Retry(e)),
                In::Engine(Event::GroupDead { group, why }) => {
                    self.groups.retain(|g| *g != group);
                    if growing.is_some_and(|g| g.0 == group) { growing = None; }
                    if self.groups.is_empty() { return Err(Fail::Retry(if why.is_empty() { "связь прервалась".into() } else { why })); }
                }
                In::Engine(Event::Tun(e)) => { if !self.stop { return Err(Fail::Retry(format!("VPN закрыт системой: {e}"))); } }
                In::Engine(Event::Ctrl { data, .. }) if data.first() == Some(&1) => self.piece(&data),
                In::Engine(Event::Ctrl { data, .. }) => {
                    let v: Value = serde_json::from_slice(&data).unwrap_or(Value::Null);
                    if v["bye"] == true { return Err(Fail::Denied("expired".into())); }
                    if let Ok(w) = serde_json::from_value::<Welcome>(v["welcome"].clone()) { self.learn(&w); self.say(Status::Update { w }); }
                    if v["r"].is_array() { if let Some((g, _)) = growing.take() { asked = None; let p = pairs(&v); if p.is_empty() { self.h.send(Cmd::Drop { group: g }); self.groups.retain(|x| *x != g); grow_after = Instant::now() + Duration::from_secs(60); } else { self.h.send(Cmd::Bind { group: g, pairs: p }); } } }
                }
                In::Joined((r, a)) if joining => {
                    joining = false;
                    self.account(a);
                    match r {
                        Ok(j) => {
                            let servers: Vec<SocketAddr> = j.turn.hosts().iter().filter_map(|h| h.to_socket_addrs().ok()?.find(|a| a.is_ipv4())).collect();
                            if !servers.is_empty() {
                                let g = self.new_group();
                                self.h.send(Cmd::Relays { group: g, servers, creds: j.turn.clone(), count: BATCH, peers: vec![] });
                                self.creds = Some((j.turn, j.expires));
                                growing = Some((g, Instant::now()));
                            }
                        }
                        Err(_) => grow_after = Instant::now() + Duration::from_secs(120),
                    }
                }
                In::Engine(Event::Relayed { group, addrs }) if growing.is_some_and(|g| g.0 == group) => {
                    let own: Vec<SocketAddr> = addrs.iter().map(|a| a.1).collect();
                    let d = json!({"r": own}).to_string().into_bytes();
                    self.h.send(Cmd::Ctrl { sid: self.sid, data: d.clone() });
                    asked = Some((d, Instant::now(), 1));
                }
                In::Engine(Event::Stats(v)) => {
                    let Some(s) = v.into_iter().find(|s| s.sid == self.sid) else { continue };
                    self.say(Status::Traffic { rx: self.base.0 + s.rx, tx: self.base.1 + s.tx, links: s.links, rtt: s.rtt_ms });
                    let moved = s.rx + s.tx > self.last.rx + self.last.tx + 100_000;
                    if moved { calm = Instant::now(); }
                    // Отправляем, а в ответ ничего: каналы умерли раньше, чем это заметил таймер.
                    silent = if s.tx > self.last.tx && s.idle >= 6 { silent + 1 } else { 0 };
                    if silent > 4 { return Err(Fail::Retry("сервер замолчал".into())); }
                    // Сервер отвечает на проверки связи каждые 15 с; долгая тишина — сеанс закрыт.
                    if s.idle > 35 { return Err(Fail::Retry("сервер не отвечает".into())); }
                    // Вниз поток тормозит сервер, поэтому нагрузку видно и по приёму: каналы заполнены больше чем на половину.
                    let load = (s.rx - self.last.rx.min(s.rx)) as f64 * 8.0 / (s.links.max(1) as f64 * 1_000_000.0);
                    busy = if s.busy || load > 0.6 { busy + 1 } else { 0 };
                    self.last = s.clone();
                    if let Some((d, at, n)) = asked.as_mut() { if growing.is_some() && at.elapsed() > Duration::from_millis(1500) && *n < 12 { self.h.send(Cmd::Ctrl { sid: self.sid, data: d.clone() }); (*at, *n) = (Instant::now(), *n + 1); } }
                    if let Some((g, at)) = growing { if at.elapsed() > Duration::from_secs(25) { asked = None; growing = None; self.h.send(Cmd::Drop { group: g }); self.groups.retain(|x| *x != g); grow_after = Instant::now() + Duration::from_secs(60); } }
                    if video { continue; }
                    let renew = self.creds.as_ref().is_some_and(|c| c.1 - 900 < (unix_ms() / 1000) as i64);
                    if renew && self.groups.len() == 1 && !joining && growing.is_none() { return Err(Fail::Retry("обновляем доступ к звонку".into())); }
                    if busy >= 2 && s.links + BATCH <= MAX_LINKS && growing.is_none() && !joining && Instant::now() > grow_after {
                        joining = true;
                        busy = 0;
                        // Доступ к ретрансляторам — из второго (видео) звонка: третий участник в первом увёл бы его на видеосервер.
                        let (t, room, acct) = (self.tx.clone(), self.calls[1].clone(), self.cfg.vk.clone());
                        std::thread::spawn(move || { t.send(In::Joined(join_room(&room, acct))).ok(); });
                    }
                    // Тишина: лишние каналы закрываем, чтобы не будить модем.
                    if calm.elapsed() > Duration::from_secs(180) && self.groups.len() > 1 && growing.is_none() {
                        for g in self.groups.split_off(1) { self.h.send(Cmd::Drop { group: g }); }
                    }
                }
                _ => {}
            }
        }
    }
}
/// Входит в звонок. Звонок `vk:` — только аккаунтом. Звонок VK Teams — гостем, а если VK не пускает гостей — аккаунтом.
/// Возвращает и аккаунт: сеанс мог обновиться, а устаревший вход сбрасывается.
fn join_room(room: &str, acct: Option<vk::Account>) -> (Result<vk::Join, vk::Error>, Option<vk::Account>) {
    let (needs, hash) = vk::split(room);
    let guest = if needs { Err(vk::Error::NeedAccount) } else { vk::join(hash) };
    let Some(mut a) = acct else { return (guest, None) };
    if !matches!(guest, Err(vk::Error::NeedAccount | vk::Error::GuestsRefused)) { return (guest, Some(a)); }
    match a.join(hash) {
        Err(vk::Error::Auth | vk::Error::Captcha) => (Err(vk::Error::Auth), None),
        r => (r, Some(a)),
    }
}
fn pairs(v: &Value) -> Vec<(SocketAddr, SocketAddr)> { v["r"].as_array().into_iter().flatten().filter_map(|p| Some((p[0].as_str()?.parse().ok()?, p[1].as_str()?.parse().ok()?))).collect() }
