//! Звонки: у каждого устройства своих два. В первом сервер сводит ретрансляторы (режим «В»),
//! во втором принимает и отдаёт данные видеодорожкой (режим «Б»). Сервер сам их создаёт и всё время в них состоит.
use crate::App;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use lastcall_core::engine::{Cmd, Event};
use lastcall_core::{noise::Note, sfu, signal::{self, Signal}, vk};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{SocketAddr, ToSocketAddrs};

use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use std::time::{Duration, Instant};

/// Не больше стольких каналов за одну просьбу.
const MAX_RELAYS: usize = 12;

/// Обращения к VK идут по одному и с паузой, чтобы после перезапуска не создать всплеск.
#[derive(Default)]
pub struct Gate(Mutex<Option<Instant>>);
impl Gate {
    pub fn pass<T>(&self, f: impl FnOnce() -> Result<T, vk::Error>) -> Result<T, vk::Error> {
        let mut g = self.0.lock().unwrap();
        if let Some(t) = *g { std::thread::sleep(t.saturating_duration_since(Instant::now())); }
        let r = f();
        let wait = match &r { Err(vk::Error::Limited(s)) => Duration::from_secs((*s).clamp(5, 600)), _ => Duration::from_millis(400) };
        *g = Some(Instant::now() + wait);
        r
    }
}

pub fn resolve(hosts: &[String]) -> Vec<SocketAddr> { hosts.iter().filter_map(|h| h.to_socket_addrs().ok()?.find(|a| a.is_ipv4())).collect() }

/// Следит, чтобы у каждого действующего устройства работали оба звонка.
pub fn supervise(app: Arc<App>) {
    let mut live: HashMap<(i64, bool), Arc<AtomicBool>> = HashMap::new();
    loop {
        let want: HashSet<(i64, bool)> = app.db.lock().unwrap().live_devices().unwrap_or_default().iter().flat_map(|d| [(d.id, false), (d.id, true)]).collect();
        // Поток звонка мог закончиться из-за сбоя: тогда признак держит только эта таблица.
        live.retain(|_, stop| Arc::strong_count(stop) > 1);
        live.retain(|k, stop| { let keep = want.contains(k); if !keep { stop.store(true, Ordering::Relaxed); } keep });
        let mut new: Vec<_> = want.into_iter().filter(|k| !live.contains_key(k)).collect();
        // Сначала основные звонки, потом запасные.
        new.sort_by_key(|k| (k.1, k.0));
        for (id, video) in new {
            let stop = Arc::new(AtomicBool::new(false));
            live.insert((id, video), stop.clone());
            let a = app.clone();
            std::thread::Builder::new().name("room".into()).stack_size(512 << 10).spawn(move || room(a, id, video, stop)).ok();
        }
        app.rooms_changed.wait(Duration::from_secs(20));
    }
}

fn room(app: Arc<App>, device: i64, video: bool, stop: Arc<AtomicBool>) {
    let mut pause = 2;
    while !stop.load(Ordering::Relaxed) && !crate::STOPPING.load(Ordering::Relaxed) {
        let begin = Instant::now();
        match visit(&app, device, video, &stop) {
            Ok(()) => pause = 1,
            Err(e) => {
                // Звонок успел поработать — значит, VK нас не отвергает, можно вернуться сразу.
                if begin.elapsed() > Duration::from_secs(10) { pause = 1; }
                app.trouble(format!("звонок устройства {device}: {e}"));
                pause = (pause * 2).min(120);
            }
        }
        app.set_room_state(device, video, false);
        for _ in 0..pause * 4 { if stop.load(Ordering::Relaxed) { return; } std::thread::sleep(Duration::from_millis(250)); }
    }
}

fn visit(app: &Arc<App>, device: i64, video: bool, stop: &AtomicBool) -> Result<(), String> {
    let d = app.db.lock().unwrap().device(device)?;
    let hash = if video { d.room_b } else { d.room_v };
    let join = if hash.is_empty() { app.vk_create() } else { app.vk_join(&hash).map(|j| (hash.clone(), j)) };
    let join = match join {
        Ok((room, j)) => { app.vk_ok(); if hash.is_empty() { app.db.lock().unwrap().set_room(device, video, &room)?; app.push_calls(device); } j }
        Err(vk::Error::LinkGone) if !hash.is_empty() => {
            // Старый звонок закрылся: создаём новый и сообщаем приложению, если оно на связи.
            app.db.lock().unwrap().set_room(device, video, "")?;
            app.trouble(format!("звонок устройства {device} закрылся, создаём новый"));
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
    };
    let room = app.db.lock().unwrap().device(device)?;
    let room = if video { room.room_b } else { room.room_v };
    let mut sig = Signal::connect(&join.endpoint, &join.peer, join.vk)?;
    let mut hello = None;
    let end = Instant::now() + Duration::from_secs(15);
    while hello.is_none() {
        if Instant::now() > end { return Err("звонок не ответил".into()); }
        hello = sig.next(Duration::from_millis(500))?.filter(|v| v["notification"] == "connection");
    }
    let hello = hello.unwrap();
    app.set_room_state(device, video, true);
    if video { return video_room(app, device, sig, hello, stop); }

    // Когда в звонке побывали трое (например, «призрак» отвалившегося телефона), VK насовсем переводит его на видеосервер,
    // и сообщения между участниками больше не доходят. Такой звонок для режима В бесполезен: заводим новый.
    let fresh = |why: &str| -> Result<(), String> {
        app.db.lock().unwrap().set_room(device, false, "")?;
        app.trouble(format!("звонок устройства {device} {why}, создаём новый"));
        Ok(())
    };
    if hello["conversation"]["topology"] == "SERVER" { return fresh("уже на видеосервере"); }
    let mut creds = (join.turn, join.expires);
    // Каждый вход в звонок через API — ещё один участник, а с третьим участником VK уводит звонок на видеосервер.
    // Поэтому дополнительные доступы к ретрансляторам берём во втором (видео) звонке: там видеосервер и так нужен.
    let spare = || { let d = app.db.lock().unwrap().device(device).ok(); d.map(|d| d.room_b).filter(|r| !r.is_empty()).unwrap_or_else(|| room.clone()) };
    let mut groups: VecDeque<u64> = VecDeque::new();
    while !stop.load(Ordering::Relaxed) && !crate::STOPPING.load(Ordering::Relaxed) {
        let Some(v) = sig.next(Duration::from_secs(1))? else { continue };
        if v["notification"] == "closed-conversation" { return Err("звонок закрыт".into()); }
        if v["notification"] == "topology-changed" && v["topology"] == "SERVER" { return fresh("перешёл на видеосервер"); }
        let Some((from, text)) = signal::whispered(&v) else { continue };
        let Some((note, req)) = B64.decode(text).ok().and_then(|m| Note::read(&app.private, &m).ok()) else { continue };
        let peers = peers(&req);
        if peers.is_empty() { continue; }
        if creds.1 - 1800 < crate::time::now() { let j = app.vk_join(&spare()).map_err(|e| e.to_string())?; creds = (j.turn, j.expires); }
        let (group, mut pairs) = app.relays(&creds.0, peers.clone());
        if pairs.is_empty() {
            // Доступ исчерпал число выделений — берём новый.
            if let Ok(j) = app.vk_join(&spare()) { creds = (j.turn, j.expires); pairs = app.relays(&creds.0, peers).1; }
        }
        groups.push_back(group);
        while groups.len() > 3 { groups.pop_front(); }
        let r = if pairs.is_empty() { json!({"e": "ретранслятор VK не отвечает"}) } else { json!({"r": pairs}) };
        if let Ok(m) = note.answer(r.to_string().as_bytes()) { sig.whisper(&from, &B64.encode(m)); }
    }
    Ok(())
}
pub fn peers(req: &[u8]) -> Vec<SocketAddr> {
    let v: Value = serde_json::from_slice(req).unwrap_or(Value::Null);
    v["r"].as_array().into_iter().flatten().filter_map(|x| x.as_str()?.parse().ok()).filter(|a: &SocketAddr| a.is_ipv4()).take(MAX_RELAYS).collect()
}

/// Ждёт клиента во втором звонке. Когда он пришёл, зовёт третьего участника: с тремя VK переводит звонок на видеосервер.
fn video_room(app: &Arc<App>, device: i64, mut sig: Signal, hello: Value, stop: &AtomicBool) -> Result<(), String> {
    let mut people = signal::others(&hello, &sig.me);
    while people.is_empty() {
        if stop.load(Ordering::Relaxed) { return Ok(()); }
        let Some(v) = sig.next(Duration::from_secs(2))? else { continue };
        if v["notification"] == "participant-joined" { people.extend(signal::id(&v["participantId"]).filter(|p| *p != sig.me)); }
        if v["notification"] == "closed-conversation" { return Err("звонок закрыт".into()); }
    }
    let hash = app.db.lock().unwrap().device(device)?.room_b;
    lastcall_core::trace!("видеозвонок устройства {device}: пришли {people:?}, топология {}", hello["conversation"]["topology"]);
    let mut extra = vec![];
    if hello["conversation"]["topology"] != "SERVER" {
        let mut ok = false;
        for _ in 0..2 {
            if let Ok(j) = app.vk_join(&hash) { if let Ok(s) = Signal::connect(&j.endpoint, &j.peer, j.vk) { extra.push(s); } }
            if sfu::wait_server(&mut sig, &Value::Null, Instant::now() + Duration::from_secs(5)).is_ok() { ok = true; break; }
        }
        if !ok { return Err("звонок не перешёл на видеосервер".into()); }
    }
    let (ours, theirs) = lastcall_core::sys::Pipe::pair().map_err(|e| e.to_string())?;
    let group = app.new_group();
    let (a, mut ours) = (app.clone(), Some(ours));
    let why = sfu::run(sig, people, theirs, true, move || {
        extra.clear();
        if let Some(s) = ours.take() { a.engine.send(Cmd::Video { group, sock: s, rate: sfu::START_RATE }); }
    });
    app.engine.send(Cmd::Drop { group });
    if why.contains("завершена") { Ok(()) } else { Err(why) }
}
impl App {
    /// Вход в звонок: `vk:` — аккаунтом владельца, иначе гостем VK Teams.
    pub fn vk_join(&self, room: &str) -> Result<vk::Join, vk::Error> {
        let (acct, hash) = vk::split(room);
        if acct { self.with_account(|a| a.join(hash)) } else { self.gate.pass(|| vk::join(hash)) }
    }
    /// Новый звонок. Возвращает, что записать в ссылку клиента. Если VK закрыл гостей — аккаунтом владельца.
    pub fn vk_create(&self) -> Result<(String, vk::Join), vk::Error> {
        let by_account = self.db.lock().unwrap().get("rooms") == "account";
        let acct = |a: &Self| a.with_account(|x| x.create()).and_then(|j| Ok((format!("vk:{}", lastcall_core::link::call_hash(&j.link).ok_or(vk::Error::Other("непонятное приглашение".into()))?), j)));
        if by_account { return acct(self); }
        match self.gate.pass(vk::create) {
            Ok(j) => Ok((lastcall_core::link::call_hash(&j.link).ok_or(vk::Error::Other("непонятное приглашение".into()))?, j)),
            Err(vk::Error::GuestsRefused) if self.has_account() => { self.trouble("VK не пускает гостей: звонки создаются аккаунтом владельца".into()); acct(self) }
            Err(e) => Err(e),
        }
    }
    pub fn has_account(&self) -> bool { !self.db.lock().unwrap().get("vk_account").is_empty() }
    pub fn account(&self) -> Option<vk::Account> { serde_json::from_str(&self.db.lock().unwrap().get("vk_account")).ok() }
    pub fn set_account(&self, a: Option<&vk::Account>) { self.db.lock().unwrap().set("vk_account", &a.map(|a| serde_json::to_string(a).unwrap()).unwrap_or_default()).ok(); }
    fn with_account<T>(&self, f: impl FnOnce(&mut vk::Account) -> Result<T, vk::Error>) -> Result<T, vk::Error> {
        let Some(mut a) = self.account() else { return Err(vk::Error::NeedAccount) };
        let before = a.clone();
        let r = self.gate.pass(|| f(&mut a));
        if a != before { self.set_account(Some(&a)); }
        if matches!(r, Err(vk::Error::Auth | vk::Error::Captcha)) { self.trouble("Вход в VK устарел: войдите заново в приложении владельца".into()); }
        r
    }
    /// Открывает свои выделения напротив выделений клиента. Возвращает пары «адрес клиента, наш адрес».
    pub fn relays(&self, creds: &lastcall_core::turn::Creds, peers: Vec<SocketAddr>) -> (u64, Vec<(SocketAddr, SocketAddr)>) {
        let group = self.new_group();
        let servers = resolve(&creds.hosts());
        if servers.is_empty() { return (group, vec![]); }
        let rx = self.watch(group);
        self.engine.send(Cmd::Relays { group, servers, creds: creds.clone(), count: peers.len(), peers });
        let end = Instant::now() + Duration::from_secs(5);
        let mut out = vec![];
        while let Ok(e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            match e { Event::Relayed { addrs, .. } => { out = addrs.into_iter().filter_map(|(p, r)| Some((p?, r))).collect(); break; } Event::GroupDead { why, .. } => { self.trouble(format!("ретранслятор: {why}")); break; } _ => {} }
        }
        self.unwatch(group);
        (group, out)
    }
}
