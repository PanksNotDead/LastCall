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
    /// Вход в аккаунт VK устарел: нужно войти заново.
    Auth,
    /// VK просит решить капчу.
    Captcha,
    /// Для этого звонка нужен аккаунт VK.
    NeedAccount,
    Other(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::LinkGone => write!(f, "звонок больше не существует"),
            Error::GuestsRefused => write!(f, "VK не пускает гостей в звонки"),
            Error::Limited(s) => write!(f, "VK просит подождать {s} с"),
            Error::Net(e) => write!(f, "нет связи с VK: {e}"),
            Error::Auth => write!(f, "вход в VK устарел, войдите заново"),
            Error::Captcha => write!(f, "VK просит пройти проверку: войдите в VK заново"),
            Error::NeedAccount => write!(f, "для этого звонка нужно войти в VK"),
            Error::Other(e) => write!(f, "VK ответил ошибкой: {e}"),
        }
    }
}
type Res<T> = Result<T, Error>;

/// Участие в звонке: адрес сигнального сокета и доступ к TURN.
#[derive(Debug, Clone)]
pub struct Join { pub endpoint: String, pub peer: String, pub turn: Creds, pub link: String, pub expires: i64, /// Звонок «VK Звонков» (аккаунт), а не VK Teams.
    pub vk: bool }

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
    if st == 401 { return Err(Error::Auth); }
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
        102 | 103 | 104 => return Err(Error::Auth),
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
        let http: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).ip_family(ureq::config::IpFamily::Ipv4Only)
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
        let peer = self_id(&endpoint);
        let expires = turn.user.split(':').next().and_then(|x| x.parse().ok()).unwrap_or((crate::unix_ms() / 1000) as i64 + 3600);
        Ok(Join { endpoint, peer, turn, link: txt(&v["join_link"]), expires, vk: false })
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

fn self_id(endpoint: &str) -> String { endpoint.split(['?', '&']).find_map(|x| x.strip_prefix("peerId=").or_else(|| x.strip_prefix("userId="))).unwrap_or("").to_string() }
fn parse_join(v: &Value, test: bool) -> Res<Join> {
    let endpoint = txt(&v["endpoint"]);
    let t = &v["turn_server"];
    let turn = Creds { urls: t["urls"].as_array().map(|a| a.iter().map(txt).collect()).unwrap_or_default(), user: txt(&t["username"]), pass: txt(&t["credential"]) };
    let host = endpoint.split("://").nth(1).and_then(|r| r.split(['/', '?']).next()).unwrap_or("");
    if !test && !(endpoint.starts_with("wss://") && host.ends_with(".okcdn.ru")) { return Err(Error::Other("неожиданный адрес звонка".into())); }
    if turn.hosts().is_empty() { return Err(Error::Other("нет серверов ретрансляции".into())); }
    let expires = turn.user.split(':').next().and_then(|x| x.parse().ok()).unwrap_or((crate::unix_ms() / 1000) as i64 + 3600);
    Ok(Join { peer: self_id(&endpoint), endpoint, turn, link: txt(&v["join_link"]), expires, vk: true })
}

/// Звонок из ссылки сервера: `vk:` впереди — звонок «VK Звонков», в него входят аккаунтом.
pub fn split(room: &str) -> (bool, &str) { match room.strip_prefix("vk:") { Some(h) => (true, h), None => (false, room) } }

/// Вход в аккаунт VK. `token` — веб-токен со страницы calls.vk.ru, живёт недолго.
/// Сеанс сервера звонков (`session`) живёт дольше и переживает устаревший токен.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub token: String,
    pub uid: i64,
    #[serde(default)] pub name: String,
    /// Когда устареет токен, unix-секунды; 0 — неизвестно.
    #[serde(default)] pub expires: i64,
    #[serde(default)] pub key: String,
    #[serde(default)] pub session: String,
    #[serde(default)] pub endpoint: String,
    #[serde(default)] pub device: String,
}
use serde::{Deserialize, Serialize};

fn http() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).ip_family(ureq::config::IpFamily::Ipv4Only)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36").build().into()
}
fn vk_post(http: &ureq::Agent, url: &str, body: &str) -> Res<Value> {
    let mut r = http.post(url).header("Content-Type", "application/x-www-form-urlencoded").header("Origin", "https://vk.com").header("Referer", "https://vk.com/").send(body).map_err(|e| Error::Net(e.to_string()))?;
    let st = r.status().as_u16();
    if st == 401 { return Err(Error::Auth); }
    if st == 429 { return Err(Error::Limited(60)); }
    let t = r.body_mut().with_config().limit(4 << 20).read_to_string().map_err(|e| Error::Net(e.to_string()))?;
    if st >= 500 { return Err(Error::Net(format!("HTTP {st}"))); }
    serde_json::from_str(&t).map_err(|_| Error::Other(format!("HTTP {st}")))
}
fn vk_error(v: &Value) -> Res<()> {
    let e = if v["error"].is_object() { &v["error"] } else { v };
    match e["error_code"].as_i64().unwrap_or(0) {
        0 => Ok(()),
        5 | 102 | 103 | 104 | 1116 => Err(Error::Auth),
        14 => Err(Error::Captcha),
        6 | 9 | 29 => Err(Error::Limited(60)),
        1114 => Err(Error::LinkGone),
        c => Err(Error::Other(format!("{c} {}", e["error_msg"].as_str().unwrap_or("")))),
    }
}

impl Account {
    fn api(&self, http: &ureq::Agent, method: &str, extra: &[(&str, &str)]) -> Res<Value> {
        let base = base("LASTCALL_VKAPI", "https://api.vk.ru");
        let (url, v) = if method == "calls.start" { (format!("{base}/method/{method}"), "5.199") } else { (format!("{base}/method/{method}?client_id=51542479"), "5.231") };
        let mut p = vec![("v", v), ("access_token", self.token.as_str())];
        p.extend_from_slice(extra);
        let r = vk_post(http, &url, &form(&p))?;
        vk_error(&r)?;
        Ok(r["response"].clone())
    }
    /// Проверяет новый вход и сразу открывает сеанс сервера звонков.
    pub fn login(token: &str, uid: i64, expires: i64) -> Res<Self> {
        let mut a = Account { token: token.trim().into(), uid, expires, ..Default::default() };
        let r = a.api(&http(), "users.get", &[])?;
        let u = &r[0];
        if u["id"].as_i64() != Some(uid) { return Err(Error::Other("VK вернул другой аккаунт".into())); }
        a.name = format!("{} {}", u["first_name"].as_str().unwrap_or(""), u["last_name"].as_str().unwrap_or("")).trim().into();
        a.renew()?;
        Ok(a)
    }
    /// Новый сеанс сервера звонков по токену.
    pub fn renew(&mut self) -> Res<()> {
        let h = http();
        let key = txt(&self.api(&h, "calls.getSettings", &[])?["settings"]["public_key"]);
        let t = self.api(&h, "messages.getCallToken", &[("env", "production")])?;
        let endpoint = { let e = txt(&t["api_base_url"]); let e = if e.is_empty() { base("LASTCALL_FB", "https://calls.okcdn.ru") } else { e.trim_end_matches('/').to_string() }; if e.ends_with("/fb.do") { e } else { format!("{e}/fb.do") } };
        let test = std::env::var_os("LASTCALL_FB").is_some();
        let host = endpoint.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("");
        if !test && !(endpoint.starts_with("https://") && (host.ends_with(".okcdn.ru") || host.ends_with(".ok.ru"))) { return Err(Error::Other("неожиданный адрес сервера звонков".into())); }
        if key.is_empty() { return Err(Error::Other("VK не прислал ключ звонков".into())); }
        if self.device.is_empty() { self.device = crate::uuid4(); }
        let data = json!({"version": 3, "device_id": self.device, "client_type": "SDK_JS", "client_version": 1.1, "auth_token": txt(&t["token"])}).to_string();
        let r = vk_post(&h, &endpoint, &form(&[("method", "auth.anonymLogin"), ("format", "JSON"), ("application_key", &key), ("session_data", &data)]))?;
        vk_error(&r)?;
        let s = txt(&r["session_key"]);
        if s.is_empty() { return Err(Error::Other("нет сеанса звонков".into())); }
        (self.key, self.session, self.endpoint) = (key, s, endpoint);
        Ok(())
    }
    fn fb(&mut self, method: &str, extra: &[(&str, &str)]) -> Res<Value> {
        for round in 0..2 {
            if self.session.is_empty() || round == 1 { self.renew()?; }
            let mut p = vec![("method", method), ("format", "JSON"), ("application_key", self.key.as_str()), ("session_key", self.session.as_str())];
            p.extend_from_slice(extra);
            let r = vk_post(&http(), &self.endpoint, &form(&p)).and_then(|r| vk_error(&r).map(|_| r));
            match r { Err(Error::Auth) if round == 0 => continue, r => return r }
        }
        Err(Error::Auth)
    }
    /// Входит в звонок «VK Звонков». Сеанс мог обновиться — сохраните аккаунт после вызова.
    pub fn join(&mut self, hash: &str) -> Res<Join> {
        let v = self.fb("vchat.joinConversationByLink", &[("joinLink", hash), ("isVideo", "false"), ("protocolVersion", "5"), ("capabilities", "2F7F")])?;
        parse_join(&v, std::env::var_os("LASTCALL_FB").is_some())
    }
    /// Создаёт звонок. Сначала как сайт VK; если токен устарел — через сервер звонков.
    pub fn create(&mut self) -> Res<Join> {
        let link = match self.api(&http(), "calls.start", &[]) {
            Ok(r) => txt(&r["join_link"]),
            Err(Error::Auth | Error::Captcha) => {
                let v = self.fb("vchat.startConversation", &[("conversationId", &crate::uuid4()), ("isVideo", "false"), ("protocolVersion", "5"), ("createJoinLink", "true"), ("capabilities", "2F7F")])?;
                let j = parse_join(&v, std::env::var_os("LASTCALL_FB").is_some())?;
                if j.link.is_empty() { return Err(Error::Other("звонок создан без приглашения".into())); }
                return Ok(j);
            }
            Err(e) => return Err(e),
        };
        let hash = crate::link::call_hash(&link).ok_or(Error::Other("VK прислал непонятное приглашение".into()))?;
        let mut j = self.join(&hash)?;
        j.link = link;
        Ok(j)
    }
}
