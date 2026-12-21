//! Гостевой вход в звонок VK Teams: без аккаунта и пароля. Сервер звонков тот же, что у «VK Звонков».
//!
//! Порядок шагов описан в исследовании проекта olcRTC/ghostlane (Apache-2.0).
use crate::turn::Creds;
use serde_json::{json, Value};
use std::time::Duration;

const APP_KEY: &str = "CIAPPDKGDIHBABABA";
const DEV_ID: &str = "ic1zmlWFTdkiTnkL";
const ORIGIN: &str = "https://myteam.mail.ru";

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Приглашение больше не действует.
    LinkGone,
    /// VK не пускает гостей.
    GuestsRefused,
    /// Просят подождать.
    Limited(u64),
    Net(String),
    Other(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::LinkGone => write!(f, "звонок больше не существует"),
            Error::GuestsRefused => write!(f, "VK не пускает гостей в звонки"),
            Error::Limited(s) => write!(f, "VK просит подождать {s} с"),
            Error::Net(e) => write!(f, "нет связи с VK: {e}"),
            Error::Other(e) => write!(f, "VK ответил ошибкой: {e}"),
        }
    }
}
type Res<T> = Result<T, Error>;

/// Участие в звонке: адрес сигнального сокета и доступ к TURN.
#[derive(Debug, Clone)]
pub struct Join { pub endpoint: String, pub peer: String, pub turn: Creds, pub link: String, pub expires: i64 }

/// Гость. Один гость может создать звонок или войти в существующий.
pub struct Guest { http: ureq::Agent, token: String, session: String, fb: String }

fn base(var: &str, default: &str) -> String { std::env::var(var).unwrap_or_else(|_| default.into()) }
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
fn form(p: &[(&str, &str)]) -> String { p.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&") }
fn txt(v: &Value) -> String { match v { Value::String(s) => s.clone(), Value::Number(n) => n.to_string(), _ => String::new() } }

fn post(http: &ureq::Agent, url: &str, kind: &str, body: &str) -> Res<Value> {
    let mut r = http.post(url).header("Content-Type", kind).header("Origin", ORIGIN).header("Referer", &format!("{ORIGIN}/")).send(body).map_err(|e| Error::Net(e.to_string()))?;
    let st = r.status().as_u16();
    if st == 429 {
        let w = r.headers().get("Retry-After").and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(60);
        return Err(Error::Limited(w));
    }
    let t = r.body_mut().with_config().limit(4 << 20).read_to_string().map_err(|e| Error::Net(e.to_string()))?;
    if st >= 500 { return Err(Error::Net(format!("HTTP {st}"))); }
    let v: Value = serde_json::from_str(&t).map_err(|_| Error::Other(format!("HTTP {st}")))?;
    match v["error_code"].as_i64().unwrap_or(0) {
        0 => {}
        1114 => return Err(Error::LinkGone),
        960 => return Err(Error::GuestsRefused),
        c if v["error_msg"].as_str().is_some_and(|m| m.to_lowercase().contains("flood")) || c == 11 => return Err(Error::Limited(60)),
        c => return Err(Error::Other(format!("{c} {}", v["error_msg"].as_str().unwrap_or("")))),
    }
    let c = v["status"]["code"].as_i64().unwrap_or(20000);
    if c != 20000 { return Err(Error::Other(format!("{c} {}", v["status"]["reason"].as_str().unwrap_or("")))); }
    Ok(v)
}

impl Guest {
    /// `hash` — приглашение, для которого нужен гость; пусто — гость создаёт свой звонок.
    pub fn new(hash: &str) -> Res<Self> {
        let http: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36").build().into();
        let api = base("LASTCALL_RAPI", "https://u.myteam.vmailru.net") + "/api/v150";
        let fb = base("LASTCALL_FB", "https://calls.okcdn.ru") + "/fb.do";
        let scope = if hash.is_empty() { "calls/probe".to_string() } else { format!("calls/{hash}") };
        let v = post(&http, &format!("{api}/rapi/auth/guest"), "application/json", &json!({"reqId": crate::uuid4(), "params": {"name": "Гость", "scopes": [scope]}}).to_string())?;
        let (idt, sn) = (txt(&v["results"]["token"]), txt(&v["results"]["sn"]));
        if idt.is_empty() || sn.is_empty() { return Err(Error::Other("нет гостевого доступа".into())); }
        // Запятые должны остаться как есть: полностью закодированную форму сервер отклоняет.
        let body = format!("ts={}&a={}&userSn={}&k={DEV_ID}&view=online&clientName=webVKTeams&language=ru-RU&deviceId={}&sessionTimeout=2592000&assertCaps=094613584C7F11D18222444553540000,0946135C4C7F11D18222444553540000&events=myInfo,presence,webrtcMsg&includePresenceFields=aimId,state",
            crate::unix_ms() / 1000, enc(&idt), enc(&sn), crate::hex(&crate::random::<16>()));
        let v = post(&http, &format!("{api}/wim/aim/startSession"), "application/x-www-form-urlencoded", &body)?;
        let aim = txt(&v["response"]["data"]["aimsid"]);
        if aim.is_empty() { return Err(Error::Other("нет сеанса".into())); }
        let v = post(&http, &format!("{api}/rapi/okcalls/getAuthToken"), "application/json", &json!({"reqId": crate::uuid4(), "aimsid": aim}).to_string())?;
        let token = txt(&v["results"]["token"]);
        if token.is_empty() { return Err(Error::Other("нет доступа к звонкам".into())); }
        let data = json!({"version": 3, "device_id": crate::uuid4(), "client_version": 1.1, "client_type": "SDK_JS", "auth_token": token}).to_string();
        let v = post(&http, &fb, "application/x-www-form-urlencoded", &form(&[("method", "auth.anonymLogin"), ("format", "JSON"), ("application_key", APP_KEY), ("session_data", &data)]))?;
        let session = txt(&v["session_key"]);
        if session.is_empty() { return Err(Error::Other("нет ключа сеанса".into())); }
        Ok(Guest { http, token, session, fb })
    }
    fn call(&self, method: &str, extra: &[(&str, &str)]) -> Res<Join> {
        let mut p = vec![("method", method), ("format", "JSON"), ("application_key", APP_KEY), ("session_key", &self.session), ("anonymToken", &self.token), ("isVideo", "false"), ("protocolVersion", "6"), ("capabilities", "253F")];
        p.extend_from_slice(extra);
        let v = post(&self.http, &self.fb, "application/x-www-form-urlencoded", &form(&p))?;
        let endpoint = txt(&v["endpoint"]);
        let t = &v["turn_server"];
        let turn = Creds { urls: t["urls"].as_array().map(|a| a.iter().map(txt).collect()).unwrap_or_default(), user: txt(&t["username"]), pass: txt(&t["credential"]) };
        let host = endpoint.split("://").nth(1).and_then(|r| r.split(['/', '?']).next()).unwrap_or("");
        let test = std::env::var_os("LASTCALL_FB").is_some();
        if !test && !(endpoint.starts_with("wss://") && host.ends_with(".okcdn.ru")) { return Err(Error::Other("неожиданный адрес звонка".into())); }
        if turn.hosts().is_empty() { return Err(Error::Other("нет серверов ретрансляции".into())); }
        let peer = endpoint.split(['?', '&']).find_map(|x| x.strip_prefix("peerId=")).unwrap_or("").to_string();
        let expires = turn.user.split(':').next().and_then(|x| x.parse().ok()).unwrap_or((crate::unix_ms() / 1000) as i64 + 3600);
        Ok(Join { endpoint, peer, turn, link: txt(&v["join_link"]), expires })
    }
    pub fn join(&self, hash: &str) -> Res<Join> { self.call("vchat.joinConversationByLink", &[("joinLink", hash)]) }
    /// Создаёт звонок; `link` в ответе — приглашение для второй стороны.
    pub fn create(&self) -> Res<Join> {
        let j = self.call("vchat.startConversation", &[("conversationId", &crate::uuid4()), ("createJoinLink", "true")])?;
        if j.link.is_empty() { return Err(Error::Other("звонок создан без приглашения".into())); }
        Ok(j)
    }
}
pub fn join(hash: &str) -> Res<Join> { Guest::new(hash)?.join(hash) }
pub fn create() -> Res<Join> { Guest::new("")?.create() }
