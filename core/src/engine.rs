//! Цикл обмена: один поток, epoll. Общий для сервера и телефона.
//!
//! TUN → очередь сеанса → канал с готовым «окном» → шифрование на месте → сокет, и обратно.
use crate::noise::Keys;
use crate::sched::{Pace, Queue};
use crate::sys::{self, Epoll, Waker};
use crate::turn::{self, Creds, Turn};
use crate::wire::{self, Opener, Sealer, BODY, BUF, HEAD};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixDatagram;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum Cmd {
    /// Открыть выделения TURN; peers известны сразу (сервер) или придут позже (телефон).
    Relays { group: u64, servers: Vec<SocketAddr>, creds: Creds, count: usize, peers: Vec<SocketAddr> },
    /// Пары (наш адрес на ретрансляторе, адрес другой стороны).
    Bind { group: u64, pairs: Vec<(SocketAddr, SocketAddr)> },
    /// Канал видеозвонка: другой конец держит поток WebRTC.
    Video { group: u64, sock: UnixDatagram, rate: f64 },
    Drop { group: u64 },
    /// Готовый пакет рукопожатия во все каналы группы либо в один канал.
    Raw { group: u64, link: Option<usize>, pkt: Vec<u8> },
    Session(NewSession),
    Close { sid: u32 },
    Ctrl { sid: u32, data: Vec<u8> },
    Tun(OwnedFd),
    Stop,
}
pub struct NewSession { pub keys: Keys, pub ip: u32, pub device: i64, pub group: u64 }

#[derive(Debug)]
pub enum Event {
    /// (адрес другой стороны, если известен; наш адрес на ретрансляторе)
    Relayed { group: u64, addrs: Vec<(Option<SocketAddr>, SocketAddr)> },
    /// Хотя бы один канал группы готов передавать.
    Ready { group: u64 },
    GroupDead { group: u64, why: String },
    Init { group: u64, link: usize, pkt: Vec<u8> },
    Resp { pkt: Vec<u8> },
    Ctrl { sid: u32, device: i64, data: Vec<u8> },
    Stats(Vec<Stat>),
    Tun(String),
}
#[derive(Debug, Clone, Default)]
pub struct Stat { pub sid: u32, pub device: i64, pub group: u64, pub rx: u64, pub tx: u64, pub links: usize, pub idle: u64, pub rate: u64, pub rtt_ms: u32, pub busy: bool, pub dropped: u64 }

pub struct Handle { pub tx: Sender<Cmd>, pub waker: Arc<Waker> }
impl Handle {
    pub fn send(&self, c: Cmd) { if self.tx.send(c).is_ok() { self.waker.wake(); } }
}
impl Clone for Handle { fn clone(&self) -> Self { Handle { tx: self.tx.clone(), waker: self.waker.clone() } } }

enum Sock { Udp(UdpSocket), Video(UnixDatagram) }
impl Sock { fn fd(&self) -> RawFd { match self { Sock::Udp(s) => s.as_raw_fd(), Sock::Video(s) => s.as_raw_fd() } } }

struct Link {
    sock: Sock,
    turn: Option<Turn>,
    group: u64,
    slot: u8,
    sid: u32,
    pace: Pace,
    born: Instant,
    last_rx: Instant,
    last_ping: Instant,
    /// Что пришло по каналу: для отчёта отправителю.
    peer_slot: u8,
    rx_top: u16,
    rx_got: u16,
    rx_new: bool,
    rx_any: bool,
}
impl Link {
    fn usable(&self) -> bool { self.turn.as_ref().is_none_or(|t| t.ready()) }
    /// Канал замолчал под нагрузкой — данные в него не ставим, пока не ответит на проверку.
    fn suspect(&self, now: Instant) -> bool { self.pace.unanswered > 40 && now - self.last_rx > Duration::from_millis(900 + (self.pace.srtt * 4000.0) as u64) }
}
struct Session {
    keys: (Sealer, Opener),
    device: i64,
    ip: u32,
    group: u64,
    queue: Queue,
    /// Крупные служебные пакеты (куски обновления): идут в общем темпе каналов, вперемешку с данными.
    bulk: std::collections::VecDeque<Vec<u8>>,
    rx: u64,
    tx: u64,
    seen: Instant,
    confirmed: bool,
    fb_at: Option<Instant>,
    busy_at: Instant,
    retired: Option<Instant>,
}
struct Group { want: usize, reported: bool, ready: bool, born: Instant, err: String }

pub struct Engine {
    server: bool,
    ep: Epoll,
    waker: Arc<Waker>,
    cmds: Receiver<Cmd>,
    out: Sender<Event>,
    tun: Option<OwnedFd>,
    links: Vec<Option<Link>>,
    sessions: HashMap<u32, Session>,
    routes: HashMap<u32, u32>,
    groups: HashMap<u64, Group>,
    pool: Vec<Vec<u8>>,
    rr: usize,
    last_rate: Option<f64>,
}

const ID_WAKE: u64 = u64::MAX;
const ID_TUN: u64 = u64::MAX - 1;
const FEEDBACK: Duration = Duration::from_millis(40);

/// Создаёт цикл; `run` блокирует поток до `Cmd::Stop`.
pub fn new(server: bool, out: Sender<Event>) -> std::io::Result<(Engine, Handle)> {
    let (tx, cmds) = std::sync::mpsc::channel();
    let waker = Arc::new(Waker::new()?);
    let ep = Epoll::new()?;
    ep.add(waker.fd(), ID_WAKE)?;
    let e = Engine { server, ep, waker: waker.clone(), cmds, out, tun: None, links: vec![], sessions: HashMap::new(), routes: HashMap::new(), groups: HashMap::new(), pool: vec![], rr: 0, last_rate: None };
    Ok((e, Handle { tx, waker }))
}

impl Engine {
    pub fn run(mut self) {
        let mut ids = vec![];
        let mut tick = Instant::now();
        let mut stats = tick;
        let mut wait = 50;
        loop {
            self.ep.wait(&mut ids, wait);
            let mut now = Instant::now();
            for i in 0..ids.len() {
                match ids[i] {
                    ID_WAKE => {
                        self.waker.clear();
                        while let Ok(c) = self.cmds.try_recv() { if !self.command(c, now) { return; } }
                    }
                    ID_TUN => self.read_tun(now),
                    n => self.read_link(n as usize, now),
                }
            }
            now = Instant::now();
            if now - tick >= Duration::from_millis(50) { tick = now; self.tick(now); }
            if now - stats >= Duration::from_secs(1) { stats = now; self.stats(now); }
            wait = self.pump(now);
        }
    }

    fn emit(&self, e: Event) { let _ = self.out.send(e); }
    fn fresh(&mut self) -> Vec<u8> { self.pool.pop().unwrap_or_else(|| Vec::with_capacity(BUF)) }
    fn recycle(&mut self, b: Vec<u8>) { if self.pool.len() < 512 { self.pool.push(b); } }

    fn add_link(&mut self, sock: Sock, turn: Option<Turn>, group: u64, rate: Option<f64>, now: Instant) -> usize {
        let i = self.links.iter().position(|l| l.is_none()).unwrap_or_else(|| { self.links.push(None); self.links.len() - 1 });
        sys::set_nonblock(sock.fd()).ok();
        sys::buffers(sock.fd(), 1 << 20);
        self.ep.add(sock.fd(), i as u64).ok();
        let sid = if self.server { 0 } else { self.sessions.iter().find(|(_, s)| s.retired.is_none()).map_or(0, |(k, _)| *k) };
        let slot = self.free_slot(sid);
        self.links[i] = Some(Link { sock, turn, group, slot, sid, pace: Pace::new(now, rate), born: now, last_rx: now, last_ping: now - Duration::from_secs(60), peer_slot: 0, rx_top: 0, rx_got: 0, rx_new: false, rx_any: false });
        i
    }
    /// Номер канала, не занятый в этом сеансе.
    fn free_slot(&self, sid: u32) -> u8 { (0..=255).find(|n| !self.links.iter().flatten().any(|l| l.sid == sid && l.slot == *n)).unwrap_or(255) }
    fn drop_link(&mut self, i: usize) {
        if let Some(mut l) = self.links[i].take() {
            self.ep.del(l.sock.fd());
            if let Some(p) = l.turn.as_mut().and_then(|t| t.close()) { sys::write(l.sock.fd(), &p).ok(); }
        }
    }
    fn group_links(&self, g: u64) -> Vec<usize> { (0..self.links.len()).filter(|&i| self.links[i].as_ref().is_some_and(|l| l.group == g)).collect() }

    fn command(&mut self, c: Cmd, now: Instant) -> bool {
        match c {
            Cmd::Stop => {
                for i in 0..self.links.len() { self.drop_link(i); }
                return false;
            }
            Cmd::Tun(fd) => {
                if let Some(old) = self.tun.take() { self.ep.del(old.as_raw_fd()); }
                sys::set_nonblock(fd.as_raw_fd()).ok();
                if let Err(e) = self.ep.add(fd.as_raw_fd(), ID_TUN) { self.emit(Event::Tun(e.to_string())); }
                self.tun = Some(fd);
            }
            Cmd::Relays { group, servers, creds, count, peers } => {
                let g = self.groups.entry(group).or_insert(Group { want: 0, reported: false, ready: false, born: now, err: String::new() });
                g.want += count;
                (g.reported, g.born) = (false, now);
                for n in 0..count {
                    let addr = servers[n % servers.len()];
                    let bind: SocketAddr = if addr.is_ipv6() { "[::]:0".parse().unwrap() } else { "0.0.0.0:0".parse().unwrap() };
                    let sock = match UdpSocket::bind(bind).and_then(|s| s.connect(addr).map(|_| s)) {
                        Ok(s) => s,
                        Err(e) => { self.groups.get_mut(&group).unwrap().err = e.to_string(); continue; }
                    };
                    let mut o = vec![];
                    let mut t = Turn::new(&creds, now, &mut o);
                    if let Some(p) = peers.get(n) { t.bind(*p, now, &mut o); }
                    for p in o { sys::write(sock.as_raw_fd(), &p).ok(); }
                    let r = self.last_rate;
                    self.add_link(Sock::Udp(sock), Some(t), group, r, now);
                }
            }
            Cmd::Bind { group, pairs } => {
                for i in self.group_links(group) {
                    let l = self.links[i].as_mut().unwrap();
                    let Some(t) = l.turn.as_mut().filter(|t| !t.has_peer()) else { continue };
                    match pairs.iter().find(|p| Some(p.0) == t.relayed) {
                        Some(p) => {
                            let mut o = vec![];
                            t.bind(p.1, now, &mut o);
                            for p in o { sys::write(l.sock.fd(), &p).ok(); }
                        }
                        // Для этого выделения у другой стороны пары не нашлось.
                        None => self.lost(i, ""),
                    }
                }
            }
            Cmd::Video { group, sock, rate } => {
                self.groups.insert(group, Group { want: 1, reported: true, ready: true, born: now, err: String::new() });
                self.add_link(Sock::Video(sock), None, group, Some(rate), now);
                self.emit(Event::Ready { group });
            }
            Cmd::Drop { group } => {
                for i in self.group_links(group) { self.drop_link(i); }
                self.groups.remove(&group);
            }
            Cmd::Raw { group, link, pkt } => {
                for i in self.group_links(group) {
                    if link.is_none_or(|l| l == i) && self.links[i].as_ref().unwrap().usable() { self.send(i, &mut pkt.clone(), now); }
                }
            }
            Cmd::Session(n) => {
                let sid = n.keys.sid;
                let s = Session { keys: (Sealer::new(&n.keys.tx), Opener::new(&n.keys.rx)), device: n.device, ip: n.ip, group: n.group, queue: Queue::default(), bulk: Default::default(), rx: 0, tx: 0, seen: now, confirmed: !self.server, fb_at: None, busy_at: now - Duration::from_secs(60), retired: None };
                if !self.server {
                    for o in self.sessions.values_mut() { o.retired = Some(now); }
                    for l in self.links.iter_mut().flatten() { l.sid = sid; l.last_ping = now - Duration::from_secs(60); }
                    self.routes.insert(0, sid);
                }
                self.sessions.insert(sid, s);
                self.tick(now);
            }
            Cmd::Close { sid } => self.close(sid),
            Cmd::Ctrl { sid, data } => self.control(sid, wire::T_CTRL, &data, now),
        }
        true
    }
    fn close(&mut self, sid: u32) {
        self.sessions.remove(&sid);
        self.routes.retain(|_, v| *v != sid);
        if self.server {
            let gs: Vec<u64> = self.links.iter().flatten().filter(|l| l.sid == sid).map(|l| l.group).collect();
            for g in gs { for i in self.group_links(g) { self.drop_link(i); } if self.groups.remove(&g).is_some() { self.emit(Event::GroupDead { group: g, why: String::new() }); } }
        }
    }

    /// `pkt` начинается с четырёх байт под заголовок ChannelData.
    fn send(&mut self, i: usize, pkt: &mut [u8], _now: Instant) {
        let l = self.links[i].as_ref().unwrap();
        let r = if l.turn.is_some() {
            let n = (pkt.len() - HEAD) as u16;
            pkt[..2].copy_from_slice(&turn::CHANNEL.to_be_bytes());
            pkt[2..4].copy_from_slice(&n.to_be_bytes());
            sys::write(l.sock.fd(), pkt)
        } else { sys::write(l.sock.fd(), &pkt[HEAD..]) };
        let _ = r;
    }
    /// Шифрует и отправляет служебное сообщение через выбранный канал.
    fn frame(&mut self, i: usize, ty: u8, data: &[u8], now: Instant) {
        let l = self.links[i].as_mut().unwrap();
        let sid = l.sid;
        let Some(s) = self.sessions.get_mut(&sid) else { return };
        let mut b = self.pool.pop().unwrap_or_default();
        b.clear();
        b.resize(BODY, 0);
        b.extend_from_slice(data);
        let seq = l.pace.sent(now, b.len() + 48);
        s.keys.0.seal(&mut b, sid, ty, l.slot, seq);
        self.send(i, &mut b, now);
        self.recycle(b);
    }
    fn control(&mut self, sid: u32, ty: u8, data: &[u8], now: Instant) {
        // Крупные служебные пакеты (куски обновления) отправляет общий темп каналов:
        // пачкой разом их срезает ограничение скорости ретранслятора.
        if data.len() > 600 {
            if let Some(s) = self.sessions.get_mut(&sid) {
                if s.bulk.len() < 512 { let mut b = self.pool.pop().unwrap_or_default(); b.clear(); b.resize(BODY, 0); b.extend_from_slice(data); s.bulk.push_back(b); }
                return;
            }
        }
        if let Some(i) = self.best(sid, now, true) { self.frame(i, ty, data, now); }
    }
    /// Канал с наименьшей задержкой; `force` — даже если его окно ещё не подошло.
    fn best(&self, sid: u32, now: Instant, force: bool) -> Option<usize> {
        let mut best: Option<(f64, usize)> = None;
        for (i, l) in self.links.iter().enumerate() {
            let Some(l) = l else { continue };
            if l.sid != sid || !l.usable() || (!force && (!l.pace.ready(now) || l.suspect(now))) { continue; }
            let score = l.pace.srtt + if l.suspect(now) { 10.0 } else { 0.0 } + if self.server && !l.rx_any { 20.0 } else { 0.0 };
            if best.is_none_or(|(b, _)| score < b) { best = Some((score, i)); }
        }
        best.map(|b| b.1)
    }

    /// Раздаёт очереди по каналам. Возвращает, через сколько мс проснуться.
    fn pump(&mut self, now: Instant) -> i32 {
        let mut wake = now + Duration::from_millis(50);
        let sids: Vec<u32> = self.sessions.iter().filter(|(_, s)| !s.queue.is_empty() || !s.bulk.is_empty()).map(|(k, _)| *k).collect();
        for sid in sids {
            loop {
                let Some(i) = self.best(sid, now, false) else {
                    let next = self.links.iter().flatten().filter(|l| l.sid == sid && l.usable() && !l.suspect(now)).map(|l| l.pace.ready_at()).min();
                    if let Some(n) = next { wake = wake.min(n); }
                    if let Some(s) = self.sessions.get_mut(&sid) { s.busy_at = now; }
                    break;
                };
                let s = self.sessions.get_mut(&sid).unwrap();
                // Данные и куски обновления по очереди, чтобы скачивание не душило интернет.
                self.rr = self.rr.wrapping_add(1);
                let (ty, b) = if !s.bulk.is_empty() && (self.rr % 2 == 0 || s.queue.is_empty()) { (wire::T_CTRL, s.bulk.pop_front()) } else { (wire::T_DATA, s.queue.pop(now, &mut self.pool)) };
                let Some(mut b) = b else { break };
                let l = self.links[i].as_mut().unwrap();
                let seq = l.pace.sent(now, b.len() + 48);
                if ty == wire::T_DATA { s.tx += (b.len() - BODY) as u64; }
                s.keys.0.seal(&mut b, sid, ty, l.slot, seq);
                self.send(i, &mut b, now);
                self.recycle(b);
            }
        }
        if self.pool.len() > 512 { self.pool.truncate(512); }
        let left = wake.saturating_duration_since(Instant::now());
        left.as_micros().div_ceil(1000) as i32
    }

    fn read_tun(&mut self, now: Instant) {
        let Some(fd) = self.tun.as_ref().map(|t| t.as_raw_fd()) else { return };
        for _ in 0..64 {
            let mut b = self.fresh();
            b.clear();
            b.resize(BUF - wire::TAG, 0);
            match sys::read(fd, &mut b[BODY..]) {
                Ok(n) if n >= 20 => {
                    b.truncate(BODY + n);
                    let p = &b[BODY..];
                    let dst = u32::from_be_bytes(p[16..20].try_into().unwrap());
                    let sid = if p[0] >> 4 != 4 || n > wire::MTU { None } else { self.routes.get(if self.server { &dst } else { &0 }) };
                    if let Some(s) = sid.and_then(|s| self.sessions.get_mut(s)) {
                        if let Some(b) = s.queue.push(now, b) { self.recycle(b); }
                    } else { self.recycle(b); }
                }
                Ok(_) => { self.recycle(b); }
                Err(e) => {
                    self.recycle(b);
                    if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) {
                        self.ep.del(fd);
                        self.tun = None;
                        self.emit(Event::Tun(e.to_string()));
                    }
                    break;
                }
            }
        }
    }

    fn read_link(&mut self, i: usize, now: Instant) {
        let mut b = [0u8; 2048];
        for _ in 0..64 {
            let Some(l) = self.links.get_mut(i).and_then(|l| l.as_mut()) else { return };
            let n = match sys::read(l.sock.fd(), &mut b) {
                Ok(0) if l.turn.is_none() => return self.lost(i, "звонок завершён"),
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                Err(e) if l.turn.is_none() => return self.lost(i, &e.to_string()),
                Err(_) => return,
            };
            let p = &mut b[..n];
            if let Some(t) = l.turn.as_mut() {
                if turn::is_stun(p) {
                    let mut o = vec![];
                    let ev = t.input(p, now, &mut o);
                    for x in o { sys::write(l.sock.fd(), &x).ok(); }
                    self.turn_event(i, ev, now);
                    continue;
                }
                let Some(d) = turn::channel_data(p) else { continue };
                self.packet(i, d, now);
            } else { self.packet(i, p, now); }
        }
    }
    fn turn_event(&mut self, i: usize, ev: turn::Ev, now: Instant) {
        let g = self.links[i].as_ref().unwrap().group;
        match ev {
            turn::Ev::None => {}
            turn::Ev::Allocated(_) => self.check_relayed(g, now),
            turn::Ev::Bound => {
                self.links[i].as_mut().unwrap().last_rx = now;
                if let Some(gr) = self.groups.get_mut(&g) { if !gr.ready { gr.ready = true; self.emit(Event::Ready { group: g }); } }
                let sid = self.links[i].as_ref().unwrap().sid;
                if !self.server && self.sessions.contains_key(&sid) { self.ping(i, now); }
            }
            turn::Ev::Failed(e) => { self.lost(i, &e); self.check_relayed(g, now); }
        }
    }
    fn check_relayed(&mut self, g: u64, now: Instant) {
        let ls = self.group_links(g);
        let addrs: Vec<_> = ls.iter().filter_map(|&i| { let t = self.links[i].as_ref().unwrap().turn.as_ref()?; Some((t.peer(), t.relayed?)) }).collect();
        let pending = ls.iter().any(|&i| self.links[i].as_ref().unwrap().turn.as_ref().is_some_and(|t| t.relayed.is_none()));
        let Some(gr) = self.groups.get_mut(&g) else { return };
        // Не ждём опоздавшие выделения дольше двух секунд.
        if gr.reported || addrs.is_empty() || (pending && now - gr.born < Duration::from_secs(2)) { return; }
        gr.reported = true;
        self.emit(Event::Relayed { group: g, addrs });
    }
    fn lost(&mut self, i: usize, why: &str) {
        let Some(l) = self.links[i].as_ref() else { return };
        let g = l.group;
        self.drop_link(i);
        if let Some(gr) = self.groups.get_mut(&g) { if !why.is_empty() { gr.err = why.into(); } }
        if self.group_links(g).is_empty() {
            let why = self.groups.remove(&g).map(|g| g.err).unwrap_or_default();
            self.emit(Event::GroupDead { group: g, why });
        }
    }

    fn packet(&mut self, i: usize, p: &mut [u8], now: Instant) {
        let Some((pt, sid)) = wire::sid_of(p) else { return };
        let slot = if self.server && self.links[i].as_ref().unwrap().sid != sid { self.free_slot(sid) } else { 0 };
        let l = self.links[i].as_mut().unwrap();
        match pt {
            wire::PT_INIT if self.server => { let (group, pkt) = (l.group, p[wire::HDR..].to_vec()); return self.emit(Event::Init { group, link: i, pkt }); }
            wire::PT_RESP if !self.server => { l.last_rx = now; return self.emit(Event::Resp { pkt: p[wire::HDR..].to_vec() }); }
            wire::PT_DATA => {}
            _ => return,
        }
        let Some(s) = self.sessions.get_mut(&sid) else { return };
        let Some(m) = s.keys.1.open(p) else { return };
        s.seen = now;
        if !l.rx_any || l.sid != sid {
            // Канал впервые подтверждён ключом сеанса: с этого момента он принадлежит клиенту.
            if self.server && l.sid != sid { (l.sid, l.slot) = (sid, slot); }
            l.rx_any = true;
            (l.rx_got, l.rx_top) = (0, m.seq.wrapping_sub(1));
        }
        l.last_rx = now;
        l.peer_slot = m.path;
        l.rx_got = l.rx_got.wrapping_add(1);
        if (m.seq.wrapping_sub(l.rx_top) as i16) > 0 { l.rx_top = m.seq; }
        if !s.confirmed {
            s.confirmed = true;
            let (ip, dev) = (s.ip, s.device);
            self.routes.insert(ip, sid);
            for (k, o) in self.sessions.iter_mut() { if *k != sid && o.device == dev { o.retired.get_or_insert(now); } }
        }
        let l = self.links[i].as_mut().unwrap();
        let s = self.sessions.get_mut(&sid).unwrap();
        if m.ty != wire::T_FEEDBACK { l.rx_new = true; s.fb_at.get_or_insert(now + FEEDBACK); }
        match m.ty {
            wire::T_DATA => {
                let d = m.data;
                if d.len() < 20 || d[0] >> 4 != 4 { return; }
                // Клиент не может подставить чужой адрес.
                if self.server && u32::from_be_bytes(d[12..16].try_into().unwrap()) != s.ip { return; }
                s.rx += d.len() as u64;
                if let Some(t) = &self.tun { sys::write(t.as_raw_fd(), d).ok(); }
            }
            wire::T_PING => { let d = m.data.to_vec(); if l.sid == sid { self.frame(i, wire::T_PONG, &d, now); } }
            wire::T_PONG if m.data.len() == 8 => {
                let t = u64::from_be_bytes(m.data.try_into().unwrap());
                let d = crate::unix_ms().wrapping_sub(t);
                if d < 20_000 { l.pace.rtt((d as f64 / 1000.0).max(0.001)); }
            }
            wire::T_FEEDBACK => {
                for e in m.data.to_vec().chunks_exact(5) {
                    let slot = e[0];
                    if let Some(x) = self.links.iter_mut().flatten().find(|x| x.slot == slot && x.sid == sid) {
                        x.pace.feedback(now, u16::from_be_bytes([e[1], e[2]]), u16::from_be_bytes([e[3], e[4]]));
                    }
                }
            }
            wire::T_CTRL => { let (device, data) = (s.device, m.data.to_vec()); self.emit(Event::Ctrl { sid, device, data }); }
            _ => {}
        }
    }
    fn ping(&mut self, i: usize, now: Instant) {
        self.links[i].as_mut().unwrap().last_ping = now;
        self.frame(i, wire::T_PING, &crate::unix_ms().to_be_bytes(), now);
    }

    fn tick(&mut self, now: Instant) {
        let gs: Vec<u64> = self.groups.iter().filter(|(_, g)| !g.reported).map(|(k, _)| *k).collect();
        for g in gs { self.check_relayed(g, now); }
        for i in 0..self.links.len() {
            let Some(l) = self.links[i].as_mut() else { continue };
            if let Some(t) = l.turn.as_mut() {
                let mut o = vec![];
                let ev = t.tick(now, &mut o);
                for p in o { sys::write(l.sock.fd(), &p).ok(); }
                if ev != turn::Ev::None { self.turn_event(i, ev, now); continue; }
            }
            let quiet = now - l.last_rx;
            let Some(s) = self.sessions.get(&l.sid) else {
                // Непринятый канал сервер держит недолго, телефон — пока идёт рукопожатие.
                if self.server && now - l.born > Duration::from_secs(45) { self.lost(i, ""); }
                continue;
            };
            if !l.usable() { continue; }
            let active = now - s.busy_at < Duration::from_secs(3) || s.fb_at.is_some();
            let limit = if self.server { 75 } else if active { 8 } else { 40 };
            if quiet > Duration::from_secs(limit) { self.lost(i, "канал замолчал"); continue; }
            let every = if l.suspect(now) { 500 } else if active { 2000 } else if self.server { continue } else { 15_000 };
            if now - l.last_ping >= Duration::from_millis(every) { self.ping(i, now); }
        }
        let due: Vec<u32> = self.sessions.iter().filter(|(_, s)| s.fb_at.is_some_and(|t| now >= t)).map(|(k, _)| *k).collect();
        for sid in due {
            self.sessions.get_mut(&sid).unwrap().fb_at = None;
            let mut d = vec![];
            for l in self.links.iter_mut().flatten().filter(|l| l.sid == sid && l.rx_new) {
                l.rx_new = false;
                d.push(l.peer_slot);
                d.extend_from_slice(&l.rx_top.to_be_bytes());
                d.extend_from_slice(&l.rx_got.to_be_bytes());
            }
            for c in d.chunks(5 * 200) { self.control(sid, wire::T_FEEDBACK, c, now); }
        }
        let old: Vec<u32> = self.sessions.iter().filter(|(_, s)| s.retired.is_some_and(|t| now - t > Duration::from_secs(20)) || (self.server && now - s.seen > Duration::from_secs(90))).map(|(k, _)| *k).collect();
        for sid in old {
            // У старого сеанса могли остаться только ключи: каналы уже перешли к новому.
            self.close(sid);
        }
    }
    fn stats(&mut self, now: Instant) {
        static TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if crate::tracing() && TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 5 == 0 {
            for (sid, s) in &self.sessions {
                let ls: Vec<String> = self.links.iter().flatten().filter(|l| l.sid == *sid).map(|l| format!("{}:{}к/с rtt{}мс без_ответа{} тишина{}мс{}", l.slot, (l.pace.rate / 1000.0) as u32, (l.pace.srtt * 1000.0) as u32, l.pace.unanswered, (now - l.last_rx).as_millis(), if l.suspect(now) { " подозр" } else { "" })).collect();
                crate::trace!("сеанс {sid}: rx {} tx {} выброшено {} каналы [{}]", s.rx, s.tx, s.queue.dropped, ls.join(", "));
            }
        }
        let v: Vec<Stat> = self.sessions.iter().filter(|(_, s)| s.retired.is_none() && s.confirmed).map(|(sid, s)| {
            let ls: Vec<&Link> = self.links.iter().flatten().filter(|l| l.sid == *sid && l.usable()).collect();
            Stat { sid: *sid, device: s.device, group: ls.first().map_or(s.group, |l| l.group), rx: s.rx, tx: s.tx, links: ls.len(), idle: (now - s.seen).as_secs(), rate: ls.iter().map(|l| l.pace.rate * 8.0).sum::<f64>() as u64, rtt_ms: (ls.iter().map(|l| l.pace.srtt).fold(9.0, f64::min) * 1000.0) as u32, busy: now - s.busy_at < Duration::from_secs(1), dropped: s.queue.dropped }
        }).collect();
        if !self.server {
            let r: Vec<f64> = self.links.iter().flatten().filter(|l| l.turn.is_some()).map(|l| l.pace.rate).collect();
            if !r.is_empty() { self.last_rate = Some(r.iter().sum::<f64>() / r.len() as f64); }
        }
        self.emit(Event::Stats(v));
    }
}
pub fn ip(s: &str) -> u32 { s.parse::<Ipv4Addr>().map(u32::from).unwrap_or(0) }
