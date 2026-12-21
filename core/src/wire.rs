//! Формат пакета. Снаружи — заголовок RTP (12 байт), внутри всё зашифровано AES-256-GCM.
//!
//! `[0x80][PT][счётчик, младшие 16][счётчик, старшие 32][номер сеанса]` + шифртекст + метка 16 байт.
//! Внутри шифртекста: `[тип][канал][номер в канале, 2 байта][данные]`.
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};

pub const HDR: usize = 12;
pub const INNER: usize = 4;
pub const TAG: usize = 16;
/// Место под заголовок ChannelData перед пакетом: TURN дописывается без копирования.
pub const HEAD: usize = 4;
/// Смещение IP-пакета в буфере.
pub const BODY: usize = HEAD + HDR + INNER;
pub const MTU: usize = 1320;
pub const BUF: usize = 1600;

pub const PT_DATA: u8 = 96;
pub const PT_INIT: u8 = 97;
pub const PT_RESP: u8 = 98;

pub const T_DATA: u8 = 0;
pub const T_PING: u8 = 1;
pub const T_PONG: u8 = 2;
pub const T_FEEDBACK: u8 = 3;
pub const T_CTRL: u8 = 4;

pub struct Sealer { key: LessSafeKey, ctr: u64 }
pub struct Opener { key: LessSafeKey, win: Replay }

fn key(k: &[u8; 32]) -> LessSafeKey { LessSafeKey::new(UnboundKey::new(&AES_256_GCM, k).expect("key size")) }
fn nonce(ctr: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&ctr.to_be_bytes());
    Nonce::assume_unique_for_key(n)
}

impl Sealer {
    pub fn new(k: &[u8; 32]) -> Self { Sealer { key: key(k), ctr: 0 } }
    /// `buf`: `[HEAD][HDR][INNER][данные]`. Пишет заголовки, шифрует на месте, дописывает метку.
    pub fn seal(&mut self, buf: &mut Vec<u8>, sid: u32, ty: u8, path: u8, seq: u16) {
        self.ctr += 1;
        let c = self.ctr;
        let h = &mut buf[HEAD..BODY];
        h[0] = 0x80;
        h[1] = PT_DATA;
        h[2..4].copy_from_slice(&(c as u16).to_be_bytes());
        h[4..8].copy_from_slice(&((c >> 16) as u32).to_be_bytes());
        h[8..12].copy_from_slice(&sid.to_be_bytes());
        h[12] = ty;
        h[13] = path;
        h[14..16].copy_from_slice(&seq.to_be_bytes());
        let (aad, body) = buf[HEAD..].split_at_mut(HDR);
        let tag = self.key.seal_in_place_separate_tag(nonce(c), Aad::from(&*aad), body).expect("packet size");
        buf.extend_from_slice(tag.as_ref());
    }
}

pub fn sid_of(p: &[u8]) -> Option<(u8, u32)> {
    if p.len() < HDR || p[0] != 0x80 { return None; }
    Some((p[1], u32::from_be_bytes(p[8..12].try_into().ok()?)))
}

pub struct Inner<'a> { pub ty: u8, pub path: u8, pub seq: u16, pub data: &'a [u8] }

impl Opener {
    pub fn new(k: &[u8; 32]) -> Self { Opener { key: key(k), win: Replay::new() } }
    pub fn open<'a>(&mut self, p: &'a mut [u8]) -> Option<Inner<'a>> {
        if p.len() < HDR + INNER + TAG { return None; }
        let ctr = (u32::from_be_bytes(p[4..8].try_into().unwrap()) as u64) << 16 | u16::from_be_bytes([p[2], p[3]]) as u64;
        if !self.win.fresh(ctr) { return None; }
        let (aad, body) = p.split_at_mut(HDR);
        let n = self.key.open_in_place(nonce(ctr), Aad::from(&*aad), body).ok()?.len();
        self.win.mark(ctr);
        let b = &body[..n];
        Some(Inner { ty: b[0], path: b[1], seq: u16::from_be_bytes([b[2], b[3]]), data: &b[INNER..] })
    }
}

/// Защита от повторов. Окно большое: каналы доставляют пакеты с разной задержкой.
struct Replay { top: u64, bits: [u64; Replay::WORDS] }
impl Replay {
    const WORDS: usize = 256;
    const SIZE: u64 = (Self::WORDS as u64 - 1) * 64;
    fn new() -> Self { Replay { top: 0, bits: [0; Self::WORDS] } }
    fn fresh(&self, c: u64) -> bool {
        if c == 0 { return false; }
        if c > self.top { return true; }
        if self.top - c >= Self::SIZE { return false; }
        self.bits[(c / 64) as usize % Self::WORDS] >> (c % 64) & 1 == 0
    }
    fn mark(&mut self, c: u64) {
        if c > self.top {
            let (a, b) = (self.top / 64, c / 64);
            for w in 0..(b - a).min(Self::WORDS as u64) { self.bits[((b - w) as usize) % Self::WORDS] = 0; }
            self.top = c;
        }
        self.bits[(c / 64) as usize % Self::WORDS] |= 1 << (c % 64);
    }
}

pub fn buf(data: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(BODY + data.len() + TAG);
    b.resize(BODY, 0);
    b.extend_from_slice(data);
    b
}
/// Пакет рукопожатия: тот же вид снаружи, номер сеанса — метка попытки.
pub fn hs_packet(pt: u8, tag: u32, msg: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; HEAD];
    let r: [u8; 6] = crate::random();
    b.extend_from_slice(&[0x80, pt]);
    b.extend_from_slice(&r);
    b.extend_from_slice(&tag.to_be_bytes());
    b.extend_from_slice(msg);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_replay_tamper() {
        let k = [7u8; 32];
        let (mut s, mut o) = (Sealer::new(&k), Opener::new(&k));
        let mut pk = vec![];
        for i in 0..70_000u32 {
            let mut b = buf(&i.to_be_bytes());
            s.seal(&mut b, 9, T_DATA, 3, i as u16);
            pk.push(b[HEAD..].to_vec());
        }
        // Перестановка соседних пакетов проходит, повторы и слишком старые — нет.
        for i in (0..pk.len()).step_by(2) {
            for j in [i + 1, i] {
                let mut p = pk[j].clone();
                let r = o.open(&mut p).expect("valid");
                assert_eq!((r.ty, r.path, r.seq, r.data), (T_DATA, 3, j as u16, &(j as u32).to_be_bytes()[..]));
            }
        }
        for j in [0, 1, 60_000, 69_999] { assert!(o.open(&mut pk[j].clone()).is_none()); }
        let mut b = buf(b"x");
        s.seal(&mut b, 9, T_DATA, 0, 0);
        b[HEAD + 9] ^= 1;
        assert!(o.open(&mut b[HEAD..].to_vec()).is_none());
        assert!(o.open(&mut [0x80; 10]).is_none());
    }
}
