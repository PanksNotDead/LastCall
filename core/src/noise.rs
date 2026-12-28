//! Рукопожатие Noise IK: телефон знает ключ сервера из ссылки, сервер узнаёт устройство по его ключу.
use serde::{Deserialize, Serialize};
const PATTERN: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE: &[u8] = b"lastcall 1";

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Hello {
    /// Время отправки, мс: сервер не принимает старые записанные рукопожатия.
    pub ts: u64,
    pub token: String,
    /// Метка устройства: не даёт повторно брать пробный период и доступ в кредит.
    #[serde(default)] pub hw: String,
    #[serde(default)] pub name: String,
}
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct Welcome {
    #[serde(default, skip_serializing_if = "String::is_empty")] pub err: String,
    #[serde(default)] pub ip: String,
    #[serde(default)] pub dns: Vec<String>,
    /// Unix-время окончания; 0 — бессрочно.
    #[serde(default)] pub until: i64,
    #[serde(default)] pub calls: Vec<String>,
    /// Версии приложений, которые есть на сервере: вид → версия. Приложение сравнивает со своей.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")] pub apps: std::collections::BTreeMap<String, AppInfo>,
}
/// Файл приложения на сервере.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct AppInfo { pub version: String, pub size: u64, pub sha256: String }
#[derive(Clone)]
pub struct Keys { pub sid: u32, pub tx: [u8; 32], pub rx: [u8; 32] }

fn builder<'a>() -> snow::Builder<'a> { snow::Builder::new(PATTERN.parse().unwrap()).prologue(PROLOGUE).unwrap() }

pub fn keypair() -> ([u8; 32], [u8; 32]) {
    let k = builder().generate_keypair().unwrap();
    (k.private.try_into().unwrap(), k.public.try_into().unwrap())
}

pub struct Initiator(snow::HandshakeState);
impl Initiator {
    pub fn start(private: &[u8], server: &[u8], hello: &Hello) -> Result<(Self, Vec<u8>), String> {
        let e = |x: snow::Error| x.to_string();
        let mut hs = builder().local_private_key(private).map_err(e)?.remote_public_key(server).map_err(e)?.build_initiator().map_err(e)?;
        let mut out = vec![0u8; 1024];
        let n = hs.write_message(&serde_json::to_vec(hello).unwrap(), &mut out).map_err(e)?;
        out.truncate(n);
        Ok((Initiator(hs), out))
    }
    pub fn finish(mut self, msg: &[u8]) -> Result<(Welcome, Keys), String> {
        let mut out = vec![0u8; 2048];
        let n = self.0.read_message(msg, &mut out).map_err(|e| e.to_string())?;
        if n < 4 { return Err("короткий ответ".into()); }
        let w = serde_json::from_slice(&out[4..n]).map_err(|e| e.to_string())?;
        let (a, b) = self.0.dangerously_get_raw_split();
        Ok((w, Keys { sid: u32::from_be_bytes(out[..4].try_into().unwrap()), tx: a, rx: b }))
    }
}

pub struct Responder { hs: snow::HandshakeState, pub device: [u8; 32], pub hello: Hello }
impl Responder {
    pub fn read(private: &[u8], msg: &[u8]) -> Result<Self, String> {
        let e = |x: snow::Error| x.to_string();
        let mut hs = builder().local_private_key(private).map_err(e)?.build_responder().map_err(e)?;
        let mut out = vec![0u8; 2048];
        let n = hs.read_message(msg, &mut out).map_err(e)?;
        let device = hs.get_remote_static().and_then(|k| k.try_into().ok()).ok_or("нет ключа устройства")?;
        let hello = serde_json::from_slice(&out[..n]).map_err(|e| e.to_string())?;
        Ok(Responder { hs, device, hello })
    }
    pub fn reply(mut self, sid: u32, w: &Welcome) -> Result<(Vec<u8>, Keys), String> {
        let mut p = sid.to_be_bytes().to_vec();
        p.extend(serde_json::to_vec(w).unwrap());
        let mut out = vec![0u8; p.len() + 128];
        let n = self.hs.write_message(&p, &mut out).map_err(|e| e.to_string())?;
        out.truncate(n);
        let (a, b) = self.hs.dangerously_get_raw_split();
        Ok((out, Keys { sid, tx: b, rx: a }))
    }
}

/// Записка серверу через сообщения звонка: прочитать и ответить может только владелец ключа сервера.
pub struct Note(snow::HandshakeState);
fn nk<'a>() -> snow::Builder<'a> { snow::Builder::new("Noise_NK_25519_ChaChaPoly_BLAKE2s".parse().unwrap()).prologue(PROLOGUE).unwrap() }
impl Note {
    pub fn ask(server: &[u8], text: &[u8]) -> Result<(Self, Vec<u8>), String> {
        let mut hs = nk().remote_public_key(server).map_err(|e| e.to_string())?.build_initiator().map_err(|e| e.to_string())?;
        let mut o = vec![0; text.len() + 64];
        let n = hs.write_message(text, &mut o).map_err(|e| e.to_string())?;
        o.truncate(n);
        Ok((Note(hs), o))
    }
    pub fn read(private: &[u8], msg: &[u8]) -> Result<(Self, Vec<u8>), String> {
        let mut hs = nk().local_private_key(private).map_err(|e| e.to_string())?.build_responder().map_err(|e| e.to_string())?;
        let mut o = vec![0; msg.len()];
        let n = hs.read_message(msg, &mut o).map_err(|e| e.to_string())?;
        o.truncate(n);
        Ok((Note(hs), o))
    }
    pub fn answer(mut self, text: &[u8]) -> Result<Vec<u8>, String> {
        let mut o = vec![0; text.len() + 64];
        let n = self.0.write_message(text, &mut o).map_err(|e| e.to_string())?;
        o.truncate(n);
        Ok(o)
    }
    pub fn open(&mut self, msg: &[u8]) -> Result<Vec<u8>, String> {
        let mut o = vec![0; msg.len()];
        let n = self.0.read_message(msg, &mut o).map_err(|e| e.to_string())?;
        o.truncate(n);
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handshake() {
        let (sp, su) = keypair();
        let (cp, cu) = keypair();
        let h = Hello { ts: 5, token: "t".into(), hw: "h".into(), name: "Тел".into() };
        let (i, m1) = Initiator::start(&cp, &su, &h).unwrap();
        let r = Responder::read(&sp, &m1).unwrap();
        assert_eq!((r.device, r.hello.token.as_str()), (cu, "t"));
        let w = Welcome { ip: "10.77.0.2".into(), ..Default::default() };
        let (m2, sk) = r.reply(77, &w).unwrap();
        let (w2, ck) = i.finish(&m2).unwrap();
        assert_eq!(w2, w);
        assert_eq!((ck.sid, ck.tx, ck.rx), (77, sk.rx, sk.tx));
        let (other, _) = keypair();
        assert!(Responder::read(&other, &m1).is_err());
    }
}
