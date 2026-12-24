//! Сигнальный сокет звонка: участники, пересылка сообщений между ними, команды видеосервера.
use crate::sys::Waker;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::{client::IntoClientRequest, Message, WebSocket};

enum Stream { Plain(TcpStream), Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>) }
impl Stream { fn tcp(&self) -> &TcpStream { match self { Stream::Plain(s) => s, Stream::Tls(s) => &s.sock } } }
impl Read for Stream { fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> { match self { Stream::Plain(s) => s.read(b), Stream::Tls(s) => s.read(b) } } }
impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { match self { Stream::Plain(s) => s.write(b), Stream::Tls(s) => s.write(b) } }
    fn flush(&mut self) -> std::io::Result<()> { match self { Stream::Plain(s) => s.flush(), Stream::Tls(s) => s.flush() } }
}

pub struct Signal { out: Sender<Option<String>>, waker: Arc<Waker>, events: Receiver<Value>, held: VecDeque<Value>, seq: i64, pub me: String }

fn dial(url: &str, origin: &str) -> Result<WebSocket<Stream>, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("wss://") { (true, r) } else { (false, url.strip_prefix("ws://").ok_or("адрес звонка")?) };
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:{}", if tls { 443 } else { 80 }) };
    let mut last = String::from("адрес не найден");
    let mut tcp = None;
    for a in addr.to_socket_addrs().map_err(|e| e.to_string())? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(8)) { Ok(s) => { tcp = Some(s); break; } Err(e) => last = e.to_string() }
    }
    let tcp = tcp.ok_or(last)?;
    tcp.set_read_timeout(Some(Duration::from_secs(12))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(12))).ok();
    tcp.set_nodelay(true).ok();
    let s = if tls {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        #[allow(deprecated)]
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().map_err(|e| e.to_string())?.with_root_certificates(roots).with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(host.split(':').next().unwrap().to_string()).map_err(|e| e.to_string())?;
        Stream::Tls(Box::new(rustls::StreamOwned::new(rustls::ClientConnection::new(Arc::new(cfg), name).map_err(|e| e.to_string())?, tcp)))
    } else { Stream::Plain(tcp) };
    let mut req = url.into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert("Origin", origin.parse().map_err(|_| "origin")?);
    let (ws, _) = tungstenite::client(req, s).map_err(|e| match e { tungstenite::HandshakeError::Failure(f) => f.to_string(), _ => "нет ответа".into() })?;
    Ok(ws)
}

impl Signal {
    /// `vk` — звонок «VK Звонков» (вход аккаунтом), иначе VK Teams.
    pub fn connect(endpoint: &str, me: &str, vk: bool) -> Result<Self, String> {
        let p = if vk { "appVersion=1.1&version=5&device=browser&capabilities=2F7F&clientType=VK" } else { "appVersion=0.0.0&version=6&device=browser&capabilities=253F&clientType=VK_TEAMS" };
        let url = format!("{endpoint}{}platform=WEB&{p}&tgt=join", if endpoint.contains('?') { "&" } else { "?" });
        let ws = dial(&url, if vk { "https://vk.com" } else { "https://myteam.mail.ru" })?;
        ws.get_ref().tcp().set_nonblocking(true).map_err(|e| e.to_string())?;
        let (out, orx) = std::sync::mpsc::channel();
        let (etx, events) = std::sync::mpsc::channel();
        let waker = Arc::new(Waker::new().map_err(|e| e.to_string())?);
        let w = waker.clone();
        std::thread::Builder::new().name("signal".into()).stack_size(256 << 10).spawn(move || pump(ws, orx, etx, w)).map_err(|e| e.to_string())?;
        // Номер соединения есть и в самом адресе: берём оттуда, если его не передали.
        let me = if me.is_empty() { endpoint.split(['?', '&']).find_map(|x| x.strip_prefix("peerId=")).unwrap_or("").to_string() } else { me.to_string() };
        Ok(Signal { out, waker, events, held: VecDeque::new(), seq: 0, me })
    }
    /// Команда: порядок полей важен — command, sequence, затем остальное.
    pub fn send(&mut self, command: &str, body: Value) -> i64 {
        self.seq += 1;
        if std::env::var_os("LASTCALL_TRACE").is_some() { eprintln!(">> {command} {}", body.to_string().chars().take(200).collect::<String>()); }
        let mut m = Map::new();
        m.insert("command".into(), json!(command));
        m.insert("sequence".into(), json!(self.seq));
        if let Value::Object(o) = body { m.extend(o); }
        if self.out.send(Some(Value::Object(m).to_string())).is_ok() { self.waker.wake(); }
        self.seq
    }
    pub fn call(&mut self, command: &str, body: Value) -> Result<Value, String> {
        let seq = self.send(command, body);
        let end = Instant::now() + Duration::from_secs(12);
        loop {
            match self.events.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(v) if v["sequence"].as_i64() == Some(seq) && v["type"] != "notification" => {
                    return if v["type"] == "error" { Err(format!("{command}: {}", v["error"].as_str().unwrap_or("отказ"))) } else { Ok(v) };
                }
                Ok(v) => self.held.push_back(v),
                Err(_) => return Err(format!("{command}: нет ответа")),
            }
        }
    }
    /// Следующее уведомление. Err — звонок закрыт.
    pub fn next(&mut self, wait: Duration) -> Result<Option<Value>, String> {
        if let Some(v) = self.held.pop_front() { return Ok(Some(v)); }
        match self.events.recv_timeout(wait) {
            Ok(v) => {
                // В адресе сигналинга — номер соединения (peerId), а участники звонка называются другими номерами.
                // Узнаём свой номер участника, иначе примем себя за собеседника.
                if v["notification"] == "connection" {
                    if let Some(p) = v["conversation"]["participants"].as_array().into_iter().flatten().find(|p| id(&p["peerId"]["id"]).as_deref() == Some(self.me.as_str())).and_then(|p| id(&p["id"])) { self.me = p; }
                }
                Ok(Some(v))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err("звонок прерван".into()),
        }
    }
    /// Сообщение другому участнику. Вид — как у обычного обмена описаниями в звонке.
    pub fn whisper(&mut self, to: &str, data: &str) {
        let id: Value = to.parse::<i64>().map(|n| json!(n)).unwrap_or(json!(to));
        self.send("transmit-data", json!({"participantId": id, "data": {"sdp": {"type": "offer", "sdp": data}}}));
    }
}
impl Drop for Signal {
    fn drop(&mut self) {
        self.send("hangup", json!({"reason": "HUNGUP"}));
        let _ = self.out.send(None);
        self.waker.wake();
    }
}

/// Полученное сообщение участника: (кто, что).
pub fn whispered(v: &Value) -> Option<(String, &str)> {
    if v["notification"] != "transmitted-data" { return None; }
    Some((id(&v["participantId"]).or_else(|| id(&v["peerId"]["id"]))?, v["data"]["sdp"]["sdp"].as_str()?))
}
pub fn id(v: &Value) -> Option<String> { match v { Value::Number(n) => Some(n.to_string()), Value::String(s) if !s.is_empty() => Some(s.clone()), _ => None } }
/// Остальные участники из уведомления о входе.
pub fn others(v: &Value, me: &str) -> Vec<String> {
    v["conversation"]["participants"].as_array().into_iter().flatten().filter(|p| p["state"] != "HUNGUP" && p["state"] != "REJECTED").filter(|p| id(&p["peerId"]["id"]).as_deref() != Some(me)).filter_map(|p| id(&p["id"])).filter(|p| p != me).collect()
}

fn pump(mut ws: WebSocket<Stream>, orx: Receiver<Option<String>>, etx: Sender<Value>, w: Arc<Waker>) {
    let fd = ws.get_ref().tcp().as_raw_fd();
    let mut last = Instant::now();
    let mut quit = false;
    loop {
        w.clear();
        while let Ok(m) = orx.try_recv() {
            match m {
                Some(t) => if let Err(e) = ws.send(Message::text(t)) { if !would_block(&e) { return; } },
                None => quit = true,
            }
        }
        loop {
            match ws.read() {
                Ok(Message::Text(t)) => {
                    last = Instant::now();
                    if t.as_str() == "ping" { let _ = ws.send(Message::text("pong")); continue; }
                    if std::env::var_os("LASTCALL_TRACE").is_some() { eprintln!("<< {}", t.chars().take(600).collect::<String>()); }
                    if let Ok(v) = serde_json::from_str(&t) { if etx.send(v).is_err() && !quit { return; } }
                }
                Ok(Message::Close(_)) => { let _ = ws.flush(); return; }
                Ok(_) => last = Instant::now(),
                Err(e) if would_block(&e) => break,
                Err(_) => return,
            }
        }
        let flushed = match ws.flush() { Ok(()) => true, Err(e) if would_block(&e) => false, Err(_) => return };
        if quit && flushed { let _ = ws.close(None); let _ = ws.flush(); return; }
        // Сервер звонков присылает ping каждые пять секунд; полминуты тишины — связь потеряна.
        if last.elapsed() > Duration::from_secs(30) { return; }
        let mut p = [libc::pollfd { fd, events: libc::POLLIN | if flushed { 0 } else { libc::POLLOUT }, revents: 0 }, libc::pollfd { fd: w.fd(), events: libc::POLLIN, revents: 0 }];
        unsafe { libc::poll(p.as_mut_ptr(), 2, 10_000) };
    }
}
fn would_block(e: &tungstenite::Error) -> bool { matches!(e, tungstenite::Error::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock) }
