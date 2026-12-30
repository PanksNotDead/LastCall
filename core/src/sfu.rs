//! Режим «видео»: данные идут внутри видеодорожки через видеосервер звонка (SFU).
//!
//! Согласование повторяет веб-клиент звонков; его разобрал проект olcRTC/ghostlane (Apache-2.0).
//! Снаружи поток — обычный WebRTC: ICE, DTLS, SRTP, VP8. Внутри каждого пакета видео — один наш пакет.
use crate::signal::{self, Signal};
use crate::sys;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use crate::sys::{Pipe, Raw};
use std::time::{Duration, Instant};
use str0m::channel::{ChannelConfig, ChannelId};
use str0m::format::{Codec, FormatParams};
use str0m::media::{Direction, Frequency, MediaKind, Mid, Rid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{Extension, ExtensionMap, ExtensionValues, RtpWrite, Ssrc};
use str0m::{Candidate, Event, IceCreds, Input, Output, Rtc};

/// Настоящий ключевой кадр VP8: видеосервер пересылает только то, что похоже на видео.
const KEYFRAME: [u8; 20] = [0x30, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x10, 0x00, 0x00, 0x47, 0x08, 0x85, 0x85, 0x88, 0x99, 0x84, 0x88, 0xfc];
const MARK: [u8; 3] = [b'L', b'C', 0x80];
/// Метка куска: видеосервер VK выбрасывает пакеты длиннее ~900 байт, поэтому большие пакеты режем.
/// За ней байт «номер куска << 4 | всего кусков» и байт номера пакета.
const PART: [u8; 2] = [b'L', b'F'];
/// Сколько наших байт кладём в один пакет видео.
const CHUNK: usize = 600;
/// С чего начинать: лимит камеры в звонке — около 2 Мбит/с, дальше скорость находит планировщик.
pub const START_RATE: f64 = 2_000_000.0 / 8.0;

// ───────────── Описание сеанса (SDP) ─────────────

struct Section<'a> { lines: Vec<&'a str> }
impl<'a> Section<'a> {
    fn get(&self, p: &str) -> Option<&'a str> { self.lines.iter().find_map(|l| l.strip_prefix(p)) }
    fn all<'s>(&'s self, p: &'s str) -> impl Iterator<Item = &'a str> + 's { self.lines.iter().filter_map(move |l| l.strip_prefix(p)) }
    fn kind(&self) -> &'a str { self.lines[0][2..].split(' ').next().unwrap_or("") }
    fn dir(&self) -> &'a str { self.lines.iter().find_map(|l| matches!(*l, "a=sendonly" | "a=recvonly" | "a=sendrecv" | "a=inactive").then(|| &l[2..])).unwrap_or("") }
    /// Номера форматов с данным кодеком.
    fn pts(&self, codec: &str) -> Vec<u8> {
        self.all("a=rtpmap:").filter_map(|l| { let (pt, n) = l.split_once(' ')?; n.to_lowercase().starts_with(&format!("{codec}/")).then(|| pt.parse().ok())? }).collect()
    }
}
fn sections(sdp: &str) -> (Vec<&str>, Vec<Section<'_>>) {
    let (mut head, mut out) = (vec![], Vec::<Section>::new());
    for l in sdp.lines().map(|l| l.trim_end()).filter(|l| !l.is_empty()) {
        if l.starts_with("m=") { out.push(Section { lines: vec![l] }); } else if let Some(s) = out.last_mut() { s.lines.push(l) } else { head.push(l) }
    }
    (head, out)
}
struct Local { ufrag: String, pwd: String, print: String, session: u64, version: u32, audio: BTreeMap<String, u32> }

/// Ответ в том порядке строк, какой пишет веб-клиент: по нему видеосервер решает, включать ли пересылку.
fn answer(offer: &str, l: &mut Local) -> Result<String, String> {
    let (head, secs) = sections(offer);
    let bundle = head.iter().find(|x| x.starts_with("a=group:BUNDLE ")).ok_or("в описании звонка нет BUNDLE")?;
    l.version += 2;
    let mut o: Vec<String> = vec!["v=0".into(), format!("o=- {} {} IN IP4 127.0.0.1", l.session, l.version), "s=-".into(), "t=0 0".into(), bundle.to_string(), "a=msid-semantic: WMS lc".into()];
    for s in &secs {
        let mid = s.get("a=mid:").ok_or("раздел без mid")?;
        o.push(s.lines[0].into());
        o.push("c=IN IP4 0.0.0.0".into());
        let app = s.kind() == "application";
        if !app { o.push("a=rtcp:9 IN IP4 0.0.0.0".into()); }
        o.extend([format!("a=ice-ufrag:{}", l.ufrag), format!("a=ice-pwd:{}", l.pwd), "a=ice-options:trickle".into(), format!("a=fingerprint:{}", l.print), "a=setup:active".into(), format!("a=mid:{mid}")]);
        if app { o.push("a=sctp-port:5000".into()); continue; }
        o.extend(s.all("a=extmap:").map(|x| format!("a=extmap:{x}")));
        let codecs = || s.lines.iter().filter(|x| x.starts_with("a=rtpmap:") || x.starts_with("a=fmtp:") || x.starts_with("a=rtcp-fb:")).map(|x| x.to_string());
        match s.dir() {
            "sendonly" => { o.extend(["a=recvonly".into(), "a=rtcp-mux".into()]); o.extend(codecs()); }
            "recvonly" => {
                let audio = s.kind() == "audio";
                o.push("a=sendonly".into());
                o.push(if audio { format!("a=msid:lc {mid}-audio") } else { "a=msid:lc video".into() });
                o.push("a=rtcp-mux".into());
                o.extend(codecs());
                if audio {
                    let ssrc = *l.audio.entry(mid.into()).or_insert_with(|| u32::from_be_bytes(crate::random()) >> 1 | 1);
                    o.push(format!("a=ssrc:{ssrc} cname:lc"));
                } else {
                    o.extend(["a=rid:l send max-width=320;max-height=180;max-fps=15;max-br=180000", "a=rid:m send max-width=640;max-height=360;max-fps=20;max-br=500000", "a=rid:h send max-width=1280;max-height=720;max-fps=20;max-br=1200000", "a=simulcast:send l;m;h"].map(String::from));
                }
            }
            d => return Err(format!("раздел {mid}: направление «{d}»")),
        }
    }
    Ok(o.join("\r\n") + "\r\n")
}

// ───────────── Команды видеосервера (подмножество MessagePack) ─────────────

fn mp(o: &mut Vec<u8>, v: i64) {
    if (0..128).contains(&v) { o.push(v as u8) } else if (-32768..32768).contains(&v) { o.push(0xD1); o.extend((v as i16).to_be_bytes()) } else { o.push(0xD2); o.extend((v as i32).to_be_bytes()) }
}
/// Подписка на камеры: по номеру из реестра, а неизвестные участники — по имени.
fn layout(seq: i64, known: &BTreeMap<String, u8>, people: &HashSet<String>) -> Option<Vec<u8>> {
    let mut e: Vec<Vec<u8>> = known.values().map(|&id| if id < 128 { vec![id] } else { vec![0xCC, id] }).collect();
    // Сначала те, кто уже есть в реестре видеосервера; незнакомых — сколько влезет. Лишние участники
    // (входы через API ради доступа к ретрансляторам) камеры не включают, и без предела подписка не уходила бы вовсе.
    for p in people {
        if e.len() >= 15 { break; }
        let k = format!("u{p}:sCAMERA");
        if known.contains_key(&k) || k.len() >= 32 { continue; }
        let mut b = vec![0xA0 | k.len() as u8];
        b.extend(k.as_bytes());
        e.push(b);
    }
    e.truncate(15);
    if e.is_empty() { return None; }
    let mut o = vec![0, 0];
    mp(&mut o, seq);
    o.extend([0xC0, 0x90 | e.len() as u8]);
    for mut b in e {
        b.push(0);
        mp(&mut b, 1);
        mp(&mut b, 640);
        mp(&mut b, 360);
        b.push(0);
        o.extend([0xC4, b.len() as u8]);
        o.extend(b);
    }
    o.push(0xC0);
    Some(o)
}
fn registry(f: &[u8]) -> Option<BTreeMap<String, u8>> {
    if f.first() != Some(&1) { return None; }
    let (n, mut p) = match *f.get(1)? { b if b & 0xF0 == 0x80 => ((b & 15) as usize, 2), 0xDE => (u16::from_be_bytes([*f.get(2)?, *f.get(3)?]) as usize, 4), _ => return None };
    let mut m = BTreeMap::new();
    for _ in 0..n {
        let l = *f.get(p)?;
        if l & 0xE0 != 0xA0 { return None; }
        let end = p + 1 + (l & 31) as usize;
        let k = String::from_utf8_lossy(f.get(p + 1..end)?).into_owned();
        let (v, q) = match *f.get(end)? { 0xCC => (*f.get(end + 1)?, end + 2), b if b < 128 => (b, end + 1), _ => return None };
        m.insert(k, v);
        p = q;
    }
    Some(m)
}

// ───────────── Соединение ─────────────

struct Media { rtc: Rtc, sock: UdpSocket, local: SocketAddr, me: Local, remote_ufrag: String, tx: Option<(Mid, u8, Ssrc)>, cmd: ChannelId, session: String }

fn local_ip(to: SocketAddr) -> std::io::Result<std::net::IpAddr> { let s = UdpSocket::bind("0.0.0.0:0")?; sys::bypass(&s); s.connect(to)?; Ok(s.local_addr()?.ip()) }

fn open(offer: &str, session: &str) -> Result<Media, String> {
    let (head, secs) = sections(offer);
    let any = |p: &str| secs.iter().find_map(|s| s.get(p)).or_else(|| head.iter().find_map(|l| l.strip_prefix(p)));
    let cands: Vec<Candidate> = secs.iter().flat_map(|s| s.all("a=candidate:")).filter_map(|c| Candidate::from_sdp_string(&format!("candidate:{c}")).ok()).filter(|c| c.addr().is_ipv4() && c.proto() == Protocol::Udp).collect();
    let first = cands.first().ok_or("видеосервер не дал адресов")?.addr();
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    sys::bypass(&sock);
    let local = SocketAddr::new(local_ip(first).map_err(|e| e.to_string())?, sock.local_addr().map_err(|e| e.to_string())?.port());
    sock.set_nonblocking(true).ok();
    sys::buffers(sock.raw(), 1 << 20);

    let mut exts = ExtensionMap::empty();
    for s in secs.iter().filter(|s| s.kind() == "video") {
        for e in s.all("a=extmap:") {
            let Some((id, uri)) = e.split_once(' ') else { continue };
            let Some(id) = id.split('/').next().and_then(|x| x.parse::<u8>().ok()).filter(|i| (1..15).contains(i)) else { continue };
            let x = match uri.trim() {
                "urn:ietf:params:rtp-hdrext:sdes:mid" => Extension::RtpMid,
                "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id" => Extension::RtpStreamId,
                "http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time" => Extension::AbsoluteSendTime,
                "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01" => Extension::TransportSequenceNumber,
                _ => continue,
            };
            exts.set(id, x);
        }
    }
    let mut cfg = Rtc::builder().set_rtp_mode(true).clear_codecs().set_extension_map(exts).set_reordering_size_video(0);
    // Один номер формата в разных разделах значит разное, поэтому принимаем любой: содержимое проверяет наш ключ.
    let mut pts: Vec<u8> = secs.iter().filter(|s| s.kind() == "video").flat_map(|s| s.lines[0].split(' ').skip(3).filter_map(|p| p.parse().ok()).collect::<Vec<u8>>()).collect();
    pts.sort();
    pts.dedup();
    for p in pts { cfg.codec_config().add_config(p.into(), None, Codec::Vp8, Frequency::NINETY_KHZ, None, FormatParams::default()); }
    let mut rtc = cfg.build(Instant::now());
    let mut api = rtc.direct_api();
    api.set_ice_controlling(head.contains(&"a=ice-lite") || any("a=ice-lite").is_some());
    let ufrag = any("a=ice-ufrag:").ok_or("нет ice-ufrag")?.to_string();
    api.set_remote_ice_credentials(IceCreds { ufrag: ufrag.clone(), pass: any("a=ice-pwd:").ok_or("нет ice-pwd")?.into() });
    let print = any("a=fingerprint:").ok_or("нет отпечатка")?;
    let (hash, hex) = print.split_once(' ').ok_or("отпечаток")?;
    let bytes = crate::unhex(&hex.replace(':', "").to_lowercase()).ok_or("отпечаток")?;
    api.set_remote_fingerprint(str0m::crypto::Fingerprint { hash_func: hash.into(), bytes });
    let ic = api.local_ice_credentials();
    let fp = api.local_dtls_fingerprint();
    let print = format!("{} {}", fp.hash_func, fp.bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"));
    api.start_dtls(true).map_err(|e| e.to_string())?;
    api.start_sctp(true);
    api.create_data_channel(ChannelConfig { label: "producerNotification".into(), ..Default::default() });
    let cmd = api.create_data_channel(ChannelConfig { label: "producerCommand".into(), ..Default::default() });
    rtc.add_local_candidate(Candidate::host(local, "udp").map_err(|e| e.to_string())?);
    for c in cands { rtc.add_remote_candidate(c); }
    let me = Local { ufrag: ic.ufrag, pwd: ic.pass, print, session: 1_000_000_000_000_000_000 + (u64::from_be_bytes(crate::random()) >> 5), version: 0, audio: BTreeMap::new() };
    let mut m = Media { rtc, sock, local, me, remote_ufrag: ufrag, tx: None, cmd, session: session.into() };
    m.streams(offer);
    Ok(m)
}
impl Media {
    /// Заводит дорожки и потоки из описания; повторный вызов добавляет только новые.
    fn streams(&mut self, offer: &str) {
        let (_, secs) = sections(offer);
        for s in secs.iter().filter(|s| s.kind() == "video" || s.kind() == "audio") {
            let Some(mid) = s.get("a=mid:") else { continue };
            let mid = Mid::from(mid);
            let video = s.kind() == "video";
            let known = self.rtc.media(mid).is_some();
            let mut api = self.rtc.direct_api();
            if !known { api.declare_media(mid, if video { MediaKind::Video } else { MediaKind::Audio }); }
            if !video { continue; }
            match s.dir() {
                "sendonly" => for x in s.all("a=ssrc:").filter_map(|x| x.split(' ').next()?.parse::<u32>().ok()).collect::<HashSet<_>>() {
                    // Повторы ведёт наш транспорт сверху, поэтому запросы переотправки не нужны.
                    api.expect_stream_rx(x.into(), None, mid, None).suppress_nack(true);
                },
                "recvonly" if self.tx.is_none() => if let Some(&pt) = s.pts("vp8").first() {
                    let ssrc = api.new_ssrc();
                    api.declare_stream_tx(ssrc, None, mid, Some(Rid::from("l"))).set_unpaced(true);
                    self.tx = Some((mid, pt, ssrc));
                },
                _ => {}
            }
        }
        let _ = Direction::SendOnly;
    }
    /// Один наш пакет: целиком или кусками, если длинный. Возвращает, сколько пакетов видео ушло.
    /// Каждый пакет видео — отдельный полный ключевой кадр: видеосервер VK пропускает их надёжнее,
    /// чем кадры из нескольких пакетов, у которых теряются продолжения.
    fn send(&mut self, now: Instant, ts: &mut u32, seq: &mut u64, part_id: &mut u8, data: &[u8]) -> u32 {
        if data.len() <= CHUNK { *ts = ts.wrapping_add(1); self.write(now, *ts, seq, true, true, &[&MARK[..2], data]); return 1; }
        let n = data.len().div_ceil(CHUNK).min(15);
        let size = data.len().div_ceil(n);
        *part_id = part_id.wrapping_add(1);
        for (i, c) in data.chunks(size).enumerate() {
            let head = [PART[0], PART[1], (i as u8) << 4 | n as u8, *part_id];
            *ts = ts.wrapping_add(1);
            self.write(now, *ts, seq, true, true, &[&head, c]);
        }
        n as u32
    }
    fn write(&mut self, now: Instant, ts: u32, seq: &mut u64, first: bool, last: bool, parts: &[&[u8]]) {
        let Some((mid, pt, ssrc)) = self.tx else { return };
        let mut b = Vec::with_capacity(parts.iter().map(|p| p.len()).sum::<usize>() + 24);
        b.push(if first { 0x10 } else { 0 });
        if first { b.extend(KEYFRAME); }
        for p in parts { b.extend(*p); }
        *seq += 1;
        let ext = ExtensionValues { mid: Some(mid), rid: Some(Rid::from("l")), ..Default::default() };
        if let Some(s) = self.rtc.direct_api().stream_tx(&ssrc) {
            s.write_rtp(RtpWrite::new(pt.into(), (*seq).into(), ts, now, b).marker(last).ext_vals(ext));
        }
    }
}
enum Piece<'a> { Whole(&'a [u8]), Part { id: u8, idx: u8, total: u8, data: &'a [u8] } }
#[cfg(test)]
fn payload(p: &[u8]) -> Option<&[u8]> { match piece(p)? { Piece::Whole(d) => Some(d), _ => None } }
fn piece(p: &[u8]) -> Option<Piece<'_>> {
    let head = &p[..p.len().min(48)];
    if let Some(i) = head.windows(3).position(|w| w == MARK) { return Some(Piece::Whole(&p[i + 2..])); }
    let i = head.windows(2).position(|w| w == PART)?;
    let (f, id) = (*p.get(i + 2)?, *p.get(i + 3)?);
    let (idx, total) = (f >> 4, f & 15);
    if total < 2 || idx >= total { return None; }
    Some(Piece::Part { id, idx, total, data: &p[i + 4..] })
}
/// Сборка порезанных пакетов. Потерян кусок — пропадает весь пакет, как и при обычной потере.
#[derive(Default)]
struct Joiner { open: Vec<(u8, Instant, Vec<Option<Vec<u8>>>)> }
impl Joiner {
    fn add(&mut self, now: Instant, id: u8, idx: u8, total: u8, data: &[u8]) -> Option<Vec<u8>> {
        self.open.retain(|x| now - x.1 < Duration::from_secs(2));
        let k = match self.open.iter().position(|x| x.0 == id && x.2.len() == total as usize) {
            Some(k) => k,
            None => { if self.open.len() >= 64 { self.open.remove(0); } self.open.push((id, now, vec![None; total as usize])); self.open.len() - 1 }
        };
        self.open[k].2[idx as usize] = Some(data.to_vec());
        if self.open[k].2.iter().any(|x| x.is_none()) { return None; }
        let (_, _, parts) = self.open.remove(k);
        Some(parts.into_iter().flatten().flatten().collect())
    }
}

fn capabilities() -> Value {
    json!({"capabilities": {"estimatedPerformanceIndex": 0, "audioMix": true, "consumerUpdate": true, "producerNotificationDataChannelVersion": 8, "producerCommandDataChannelVersion": 3, "consumerScreenDataChannelVersion": 1, "producerScreenDataChannelVersion": 1, "asrDataChannelVersion": 1, "animojiDataChannelVersion": 2, "animojiBackendRender": true, "onDemandTracks": true, "unifiedPlan": true, "singleSession": true, "videoTracksCount": 36, "red": true, "audioShare": true, "fastScreenShare": true, "videoSuspend": false, "simulcast": true, "simulcastNativeOrder": true, "consumerFastScreenShare": false, "consumerFastScreenShareQualityOnDemand": false, "transparentAudio": false}})
}
fn accept(sig: &mut Signal, offer: &str, m: &mut Media) -> Result<(), String> {
    let mut ssrcs: Vec<&str> = vec![];
    for l in offer.lines().filter_map(|l| l.strip_prefix("a=ssrc:")?.split(' ').next()) { if !ssrcs.contains(&l) { ssrcs.push(l); } }
    let a = answer(offer, &mut m.me)?;
    if crate::tracing() { let mut on = false; for l in a.lines() { if l.starts_with("m=") { on = l.starts_with("m=application"); } if on { crate::trace!("видео: наш ответ | {l}"); } } }
    sig.call("accept-producer", json!({"description": a, "sessionId": m.session, "ssrcs": ssrcs})).map(|_| ())
}

/// Ждёт, пока звонок перейдёт на видеосервер: это происходит, когда участников больше двух.
pub fn wait_server(sig: &mut Signal, hello: &Value, end: Instant) -> Result<(), String> {
    if hello["conversation"]["topology"] == "SERVER" { return Ok(()); }
    while Instant::now() < end {
        if let Some(v) = sig.next(Duration::from_millis(500))? {
            if v["topology"] == "SERVER" || v["conversation"]["topology"] == "SERVER" { return Ok(()); }
        }
    }
    Err("звонок не перешёл на видеосервер".into())
}

/// Ведёт видеосвязь до обрыва. `people` — участники, чьё видео нужно; `pipe` — другой конец канала цикла обмена.
/// `up` вызывается, когда соединение установлено.
/// `refresh` — для сервера: пока через звонок никто не ходит, видеосвязь периодически заводится заново,
/// а новый участник в простаивающем звонке — повод переподключиться сразу. Так телефон не упирается
/// в устаревшую подписку видеосервера.
/// Выход из всех видеозвонков (сервер останавливается): звонок завершается, VK видит, что мы ушли.
pub static QUIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn run(mut sig: Signal, people: Vec<String>, pipe: Pipe, refresh: bool, mut up: impl FnMut()) -> String {
    match drive(&mut sig, people, &pipe, refresh, &mut up) { Ok(()) => "видеосвязь завершена".into(), Err(e) => e }
}
fn drive(sig: &mut Signal, people: Vec<String>, pipe: &Pipe, refresh: bool, up: &mut dyn FnMut()) -> Result<(), String> {
    sig.call("allocate-consumer", capabilities())?;
    sig.call("update-media-modifiers", json!({"mediaModifiers": {"denoise": true, "denoiseAnn": true}}))?;
    let end = Instant::now() + Duration::from_secs(25);
    let note = loop {
        if Instant::now() > end { return Err("видеосервер не прислал описание".into()); }
        match sig.next(Duration::from_millis(500))? { Some(v) if v["notification"] == "producer-updated" && v["description"].is_string() => break v, _ => {} }
    };
    sig.call("change-media-settings", json!({"mediaSettings": {"isAudioEnabled": false, "isVideoEnabled": false, "isScreenSharingEnabled": false, "isFastScreenSharingEnabled": false, "isAudioSharingEnabled": false}}))?;
    let offer = note["description"].as_str().unwrap().to_string();
    if crate::tracing() { let (h, secs) = sections(&offer); crate::trace!("видео: описание, заголовок {h:?}"); for x in secs.iter().filter(|x| x.kind() == "application") { for l in x.lines.iter().filter(|l| !l.starts_with("a=candidate")) { crate::trace!("видео: данные | {l}"); } } }
    let mut m = open(&offer, note["sessionId"].as_str().unwrap_or(""))?;
    accept(sig, &offer, &mut m)?;

    let mut st = State { people: people.into_iter().filter(|p| *p != sig.me).collect(), known: BTreeMap::new(), cmd_open: false, subscribe: false, connected: false, cseq: 0, got: 0, data: 0, sent: 0, joiner: Joiner::default(), last_data: None };
    crate::trace!("видео: я {}, жду видео от {:?}", sig.me, st.people);
    let (mut vseq, mut part_id, mut last_ts) = (0u64, 0u8, 0u32);
    let (t0, mut stat_at, mut sig_at) = (Instant::now(), Instant::now(), Instant::now());
    let mut buf = vec![0u8; 2048];
    pipe.set_nonblocking(true).ok();
    sys::buffers(pipe.raw(), 1 << 20);
    loop {
        if QUIT.load(std::sync::atomic::Ordering::Relaxed) { return Ok(()); }
        // Всё, что накопила библиотека: пакеты в сеть и события.
        let wait = loop {
            match m.rtc.poll_output().map_err(|e| e.to_string())? {
                Output::Timeout(t) => break t,
                Output::Transmit(t) => { m.sock.send_to(&t.contents, t.destination).ok(); }
                Output::Event(e) => st.event(e, &mut m, pipe, up)?,
            }
        };
        let now = Instant::now();
        if !st.connected && now - t0 > Duration::from_secs(25) { return Err("видеосервер не отвечает".into()); }
        if st.cmd_open && st.subscribe {
            st.subscribe = false;
            st.cseq += 1;
            let f = layout(st.cseq, &st.known, &st.people);
            crate::trace!("видео: подписка, известно {:?}, люди {:?}, кадр {}", st.known, st.people, f.is_some());
            if let (Some(f), Some(mut c)) = (f, m.rtc.channel(m.cmd)) { c.write(true, &f).ok(); }
        }
        if st.cmd_open && now - stat_at > Duration::from_secs(5) {
            stat_at = now;
            st.cseq += 1;
            let mut f = vec![1, 0];
            for v in [st.cseq, st.got as i64 & 0x7fff_ffff, st.got as i64 & 0x7fff_ffff] { mp(&mut f, v); }
            if let Some(mut c) = m.rtc.channel(m.cmd) { c.write(true, &f).ok(); }
            crate::trace!("видео: за 5 с получено rtp {}, из них наших {}, отправлено {}", st.got, st.data, st.sent);
        }
        let idle = st.last_data.map_or(now - t0, |t| now - t);
        if refresh && idle > Duration::from_secs(300) { crate::trace!("видео: простой, обновляем"); return Ok(()); }
        if now - sig_at > Duration::from_millis(250) {
            sig_at = now;
            while let Some(v) = sig.next(Duration::ZERO)? {
                match v["notification"].as_str().unwrap_or("") {
                    "participant-joined" if refresh && idle > Duration::from_secs(20) && now - t0 > Duration::from_secs(20) => { crate::trace!("видео: новый участник в простаивающем звонке, обновляем"); return Ok(()); }
                    "participant-joined" | "media-settings-changed" => if let Some(p) = signal::id(&v["participantId"]).filter(|p| *p != sig.me) { st.subscribe |= st.people.insert(p); },
                    "hungup" => if let Some(p) = signal::id(&v["participantId"]) { st.people.remove(&p); st.known.retain(|k: &String, _| !k.starts_with(&format!("u{p}:"))); st.subscribe = true; },
                    "closed-conversation" => return Err("звонок закрыт".into()),
                    "producer-updated" => if let Some(o) = v["description"].as_str() {
                        let (_, secs) = sections(o);
                        if secs.iter().find_map(|s| s.get("a=ice-ufrag:")).is_some_and(|u| u != m.remote_ufrag) { return Err("видеосервер сменил соединение".into()); }
                        let s = v["sessionId"].as_str().unwrap_or("").to_string();
                        crate::trace!("видео: новое описание, сеанс {s}");
                        if s != m.session { m.session = s; m.streams(o); accept(sig, o, &mut m)?; }
                    },
                    _ => {}
                }
            }
        }
        let ms = wait.saturating_duration_since(now).min(Duration::from_millis(250)).as_micros().div_ceil(1000) as i32;
        sys::poll(&[(m.sock.raw(), false), (pipe.raw(), false)], ms);
        let now = Instant::now();
        m.rtc.handle_input(Input::Timeout(now)).map_err(|e| e.to_string())?;
        for _ in 0..64 {
            let Ok((n, from)) = m.sock.recv_from(&mut buf) else { break };
            let Ok(c) = (&buf[..n]).try_into() else { continue };
            m.rtc.handle_input(Input::Receive(now, Receive { proto: Protocol::Udp, source: from, destination: m.local, contents: c })).map_err(|e| e.to_string())?;
            // В режиме RTP события надо забирать после каждого пакета.
            loop {
                match m.rtc.poll_output().map_err(|e| e.to_string())? {
                    Output::Transmit(t) => { m.sock.send_to(&t.contents, t.destination).ok(); }
                    Output::Event(e) => st.event(e, &mut m, pipe, up)?,
                    Output::Timeout(_) => break,
                }
            }
        }
        // Пакеты цикла обмена: всё, что пришло разом, — один кадр.
        let mut ts = (((now - t0).as_micros() as u64 * 9 / 100) as u32).max(last_ts);
        let mut batch: Vec<Vec<u8>> = vec![];
        while batch.len() < 32 { match pipe.recv(&mut buf) { Ok(0) => return Ok(()), Ok(n) => batch.push(buf[..n].to_vec()), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break, Err(_) => return Ok(()) } }
        if st.connected { for d in &batch { st.sent += m.send(now, &mut ts, &mut vseq, &mut part_id, d); } }
        last_ts = ts;
    }
}
struct State { people: HashSet<String>, known: BTreeMap<String, u8>, cmd_open: bool, subscribe: bool, connected: bool, cseq: i64, got: u32, data: u32, sent: u32, joiner: Joiner, last_data: Option<Instant> }
impl State {
    /// Одно событие библиотеки; одинаково для обоих мест, где их забираем.
    fn event(&mut self, e: Event, m: &mut Media, pipe: &Pipe, up: &mut dyn FnMut()) -> Result<(), String> {
        match e {
            Event::Connected => { crate::trace!("видео: DTLS готов"); if !self.connected { self.connected = true; up(); } }
            Event::IceConnectionStateChange(s) => { crate::trace!("видео: ICE {s:?}"); if s == str0m::IceConnectionState::Disconnected { return Err("видеосвязь прервалась".into()); } }
            Event::ChannelOpen(id, label) => {
                crate::trace!("видео: канал {label} открыт");
                if id == m.cmd {
                    self.cmd_open = true;
                    self.cseq += 1;
                    let mut f = vec![7, 0];
                    mp(&mut f, self.cseq);
                    f.extend([1, 1, 0xA1, b'l']);
                    for v in [320, 180, 15, 180] { mp(&mut f, v); }
                    if let Some(mut c) = m.rtc.channel(id) { c.write(true, &f).ok(); }
                    self.subscribe = true;
                }
            }
            Event::ChannelData(d) if d.id != m.cmd => match registry(&d.data) {
                Some(r) => { crate::trace!("видео: реестр {r:?}"); self.known.extend(r); self.subscribe = true; }
                None => crate::trace!("видео: служебный кадр {} байт, начало {:02x?}", d.data.len(), &d.data[..d.data.len().min(24)]),
            },
            Event::ChannelData(d) => crate::trace!("видео: ответ на команду {} байт, начало {:02x?}", d.data.len(), &d.data[..d.data.len().min(24)]),
            Event::RtpPacket(p) => {
                self.got += 1;
                match piece(&p.payload) {
                    Some(Piece::Whole(d)) => { self.data += 1; self.last_data = Some(Instant::now()); pipe.send(d).ok(); }
                    Some(Piece::Part { id, idx, total, data }) => { self.data += 1; self.last_data = Some(Instant::now()); if let Some(d) = self.joiner.add(Instant::now(), id, idx, total, data) { pipe.send(&d).ok(); } }
                    None => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_frames() {
        // Эталон — кадры, которые принимает видеосервер (формат из SDK звонков).
        let known = BTreeMap::from([("u5:sCAMERA".to_string(), 3u8)]);
        assert_eq!(layout(2, &known, &HashSet::new()).unwrap(), [0, 0, 2, 0xC0, 0x91, 0xC4, 10, 3, 0, 1, 0xD1, 2, 0x80, 0xD1, 1, 0x68, 0, 0xC0]);
        let mut f = vec![1, 0x81, 0xAA];
        f.extend(b"u5:sCAMERA");
        f.push(3);
        assert_eq!(registry(&f).unwrap(), known);
        for n in 0..f.len() { registry(&f[..n]); }
        assert!(registry(&[6, 0]).is_none());
        assert!(layout(1, &BTreeMap::new(), &HashSet::from(["77".to_string()])).unwrap().windows(12).any(|w| w == b"\xABu77:sCAMERA"));
    }
    #[test]
    fn finds_payload() {
        let mut p = vec![0x90, 0x80, 0x12, 0x10];
        p.extend(KEYFRAME);
        p.extend(b"LC\x80abc");
        assert_eq!(payload(&p).unwrap(), b"\x80abc");
        assert!(payload(b"zz").is_none());
    }
    #[test]
    fn joins_parts() {
        let data: Vec<u8> = (0..1400u32).map(|i| i as u8).collect();
        let n = data.len().div_ceil(CHUNK);
        let size = data.len().div_ceil(n);
        let mut pkts = vec![];
        for (i, c) in data.chunks(size).enumerate() { let mut p = vec![0x10]; p.extend(KEYFRAME); p.extend([b'L', b'F', (i as u8) << 4 | n as u8, 7]); p.extend(c); pkts.push(p); }
        let mut j = Joiner::default();
        let now = Instant::now();
        let mut out = None;
        for p in pkts.iter().rev() { if let Some(Piece::Part { id, idx, total, data }) = piece(p) { out = j.add(now, id, idx, total, data).or(out); } }
        assert_eq!(out.unwrap(), data);
        assert!(j.open.is_empty());
    }
}
