//! Клиент TURN (RFC 8656) без ввода-вывода: получает и отдаёт пакеты, сокетом владеет цикл обмена.
use md5::{Digest, Md5};
use ring::hmac;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

const COOKIE: u32 = 0x2112_A442;
pub const CHANNEL: u16 = 0x4001;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Creds { pub urls: Vec<String>, pub user: String, pub pass: String }
impl Creds {
    /// Адреса `host:port` серверов, доступных по UDP.
    pub fn hosts(&self) -> Vec<String> {
        let mut v: Vec<String> = vec![];
        for u in &self.urls {
            let Some(r) = u.strip_prefix("turn:") else { continue };
            let (h, q) = r.split_once('?').unwrap_or((r, ""));
            if q.contains("transport=tcp") { continue; }
            let h = if h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) { h.to_string() } else { format!("{h}:3478") };
            if !v.contains(&h) { v.push(h); }
        }
        v
    }
}

#[derive(Debug, PartialEq)]
pub enum Ev { None, Allocated(SocketAddr), Bound, Failed(String) }

#[derive(PartialEq, Clone, Copy, Debug)]
enum St { Allocating, Allocated, Binding, Ready, Dead }

struct Pending { id: [u8; 12], pkt: Vec<u8>, kind: u16, tries: u32, at: Instant }

pub struct Turn {
    user: String,
    pass: String,
    realm: Vec<u8>,
    nonce: Vec<u8>,
    key: Option<[u8; 16]>,
    st: St,
    pub relayed: Option<SocketAddr>,
    peer: Option<SocketAddr>,
    pending: Vec<Pending>,
    refresh_at: Instant,
    bind_at: Instant,
    auth_tries: u32,
}

struct Msg { b: Vec<u8> }
impl Msg {
    fn new(kind: u16) -> (Self, [u8; 12]) {
        let id: [u8; 12] = crate::random();
        let mut b = Vec::with_capacity(256);
        b.extend_from_slice(&kind.to_be_bytes());
        b.extend_from_slice(&[0, 0]);
        b.extend_from_slice(&COOKIE.to_be_bytes());
        b.extend_from_slice(&id);
        (Msg { b }, id)
    }
    fn attr(&mut self, t: u16, v: &[u8]) {
        self.b.extend_from_slice(&t.to_be_bytes());
        self.b.extend_from_slice(&(v.len() as u16).to_be_bytes());
        self.b.extend_from_slice(v);
        while self.b.len() % 4 != 0 { self.b.push(0); }
        self.set_len(0);
    }
    fn set_len(&mut self, extra: usize) {
        let n = (self.b.len() - 20 + extra) as u16;
        self.b[2..4].copy_from_slice(&n.to_be_bytes());
    }
    fn sign(&mut self, key: &[u8]) {
        self.set_len(24);
        let t = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key), &self.b);
        self.attr(0x0008, t.as_ref());
    }
}
fn xor_addr(a: SocketAddr) -> [u8; 8] {
    let IpAddr::V4(ip) = a.ip() else { return [0; 8] };
    let p = (a.port() ^ (COOKIE >> 16) as u16).to_be_bytes();
    let i = (u32::from(ip) ^ COOKIE).to_be_bytes();
    [0, 1, p[0], p[1], i[0], i[1], i[2], i[3]]
}
fn un_xor(v: &[u8]) -> Option<SocketAddr> {
    if v.len() < 8 || v[1] != 1 { return None; }
    let p = u16::from_be_bytes([v[2], v[3]]) ^ (COOKIE >> 16) as u16;
    let i = u32::from_be_bytes(v[4..8].try_into().ok()?) ^ COOKIE;
    Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(i), p)))
}
fn attrs(p: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut o = 20;
    std::iter::from_fn(move || {
        if o + 4 > p.len() { return None; }
        let (t, n) = (u16::from_be_bytes([p[o], p[o + 1]]), u16::from_be_bytes([p[o + 2], p[o + 3]]) as usize);
        let v = p.get(o + 4..o + 4 + n)?;
        o += 4 + n.div_ceil(4) * 4;
        Some((t, v))
    })
}

pub fn is_stun(p: &[u8]) -> bool { p.len() >= 20 && p[0] < 0x40 && p[4..8] == COOKIE.to_be_bytes() }
/// Данные из ChannelData нашего канала.
pub fn channel_data(p: &mut [u8]) -> Option<&mut [u8]> {
    if p.len() < 4 || u16::from_be_bytes([p[0], p[1]]) != CHANNEL { return None; }
    let n = u16::from_be_bytes([p[2], p[3]]) as usize;
    p.get_mut(4..4 + n)
}

impl Turn {
    pub fn new(c: &Creds, now: Instant, out: &mut Vec<Vec<u8>>) -> Self {
        let mut t = Turn { user: c.user.clone(), pass: c.pass.clone(), realm: vec![], nonce: vec![], key: None, st: St::Allocating, relayed: None, peer: None, pending: vec![], refresh_at: now, bind_at: now, auth_tries: 0 };
        t.request(0x0003, now, out);
        t
    }
    pub fn peer(&self) -> Option<SocketAddr> { self.peer }
    pub fn has_peer(&self) -> bool { self.peer.is_some() }
    pub fn ready(&self) -> bool { self.st == St::Ready }
    pub fn bind(&mut self, peer: SocketAddr, now: Instant, out: &mut Vec<Vec<u8>>) {
        self.peer = Some(peer);
        if self.st == St::Allocated { self.st = St::Binding; self.request(0x0009, now, out); }
    }
    fn request(&mut self, kind: u16, now: Instant, out: &mut Vec<Vec<u8>>) {
        let (mut m, id) = Msg::new(kind);
        match kind {
            0x0003 => m.attr(0x0019, &[17, 0, 0, 0]),
            0x0004 => m.attr(0x000D, &600u32.to_be_bytes()),
            0x0009 => {
                let c = CHANNEL.to_be_bytes();
                m.attr(0x000C, &[c[0], c[1], 0, 0]);
                m.attr(0x0012, &xor_addr(self.peer.unwrap()));
            }
            _ => unreachable!(),
        }
        if let Some(k) = self.key {
            m.attr(0x0006, self.user.as_bytes());
            m.attr(0x0014, &self.realm);
            m.attr(0x0015, &self.nonce);
            m.sign(&k);
        }
        self.pending.retain(|p| p.kind != kind);
        out.push(m.b.clone());
        self.pending.push(Pending { id, pkt: m.b, kind, tries: 1, at: now + Duration::from_millis(400) });
    }
    /// Освобождает выделение: сервер VK не держит его лишние минуты.
    pub fn close(&mut self) -> Option<Vec<u8>> {
        let k = self.key?;
        self.relayed?;
        let (mut m, _) = Msg::new(0x0004);
        m.attr(0x000D, &[0; 4]);
        m.attr(0x0006, self.user.as_bytes());
        m.attr(0x0014, &self.realm);
        m.attr(0x0015, &self.nonce);
        m.sign(&k);
        self.st = St::Dead;
        Some(m.b)
    }
    fn fail(&mut self, e: impl Into<String>) -> Ev { self.st = St::Dead; self.pending.clear(); Ev::Failed(e.into()) }

    pub fn input(&mut self, p: &[u8], now: Instant, out: &mut Vec<Vec<u8>>) -> Ev {
        if self.st == St::Dead { return Ev::None; }
        let Some(i) = self.pending.iter().position(|r| r.id == p[8..20]) else { return Ev::None };
        let kind = u16::from_be_bytes([p[0], p[1]]);
        let req = self.pending[i].kind;
        if kind == req | 0x0110 {
            self.pending.swap_remove(i);
            let mut code = 0;
            let (mut realm, mut nonce) = (None, None);
            for (t, v) in attrs(p) {
                match t {
                    0x0009 if v.len() >= 4 => code = (v[2] & 7) as u32 * 100 + v[3] as u32,
                    0x0014 => realm = Some(v.to_vec()),
                    0x0015 => nonce = Some(v.to_vec()),
                    _ => {}
                }
            }
            self.auth_tries += 1;
            if let (401 | 438, Some(n), true) = (code, nonce, self.auth_tries < 6) {
                if code == 401 && self.key.is_some() { return self.fail("TURN 401: доступ отклонён"); }
                self.nonce = n;
                if let Some(r) = realm { self.realm = r; }
                let mut h = Md5::new();
                h.update(self.user.as_bytes());
                h.update(b":");
                h.update(&self.realm);
                h.update(b":");
                h.update(self.pass.as_bytes());
                self.key = Some(h.finalize().into());
                self.request(req, now, out);
                return Ev::None;
            }
            return self.fail(format!("TURN {code}"));
        }
        if kind != req | 0x0100 { return Ev::None; }
        self.pending.swap_remove(i);
        self.auth_tries = 0;
        let mut life = 600;
        let mut relayed = None;
        for (t, v) in attrs(p) {
            match t {
                0x000D if v.len() == 4 => life = u32::from_be_bytes(v.try_into().unwrap()),
                0x0016 => relayed = un_xor(v),
                _ => {}
            }
        }
        match req {
            0x0003 => {
                let Some(r) = relayed else { return self.fail("TURN: нет адреса") };
                self.relayed = Some(r);
                self.refresh_at = now + Duration::from_secs((life / 2).clamp(20, 300) as u64);
                self.st = St::Allocated;
                if let Some(p) = self.peer { self.bind(p, now, out); }
                Ev::Allocated(r)
            }
            0x0004 => { self.refresh_at = now + Duration::from_secs((life / 2).clamp(20, 300) as u64); Ev::None }
            _ => {
                // Разрешение живёт 5 минут, канал — 10; продлеваем с запасом.
                self.bind_at = now + Duration::from_secs(200);
                if self.st == St::Binding { self.st = St::Ready; Ev::Bound } else { Ev::None }
            }
        }
    }
    pub fn tick(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) -> Ev {
        if self.st == St::Dead { return Ev::None; }
        for p in &mut self.pending {
            if now < p.at { continue; }
            if p.tries >= 7 { return self.fail("TURN не отвечает"); }
            p.tries += 1;
            p.at = now + Duration::from_millis(400 << p.tries.min(4));
            out.push(p.pkt.clone());
        }
        if self.st != St::Allocating && now >= self.refresh_at { self.refresh_at = now + Duration::from_secs(60); self.request(0x0004, now, out); }
        if self.st == St::Ready && now >= self.bind_at { self.bind_at = now + Duration::from_secs(60); self.request(0x0009, now, out); }
        Ev::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        let a: SocketAddr = "203.0.113.7:51820".parse().unwrap();
        assert_eq!(un_xor(&xor_addr(a)), Some(a));
        let c = Creds { urls: vec!["turn:1.2.3.4:19302".into(), "turn:1.2.3.4:19302?transport=tcp".into(), "turn:a.b".into(), "turns:x:1".into()], ..Default::default() };
        assert_eq!(c.hosts(), ["1.2.3.4:19302", "a.b:3478"]);
        // Обрезанные и чужие пакеты не должны ронять разбор.
        let mut t = Turn::new(&c, Instant::now(), &mut vec![]);
        for n in 20..60 { t.input(&[1; 60][..n], Instant::now(), &mut vec![]); }
    }
}
