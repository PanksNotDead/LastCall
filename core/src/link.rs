//! Ссылка подключения `lastcall://…`: ключ сервера, личный код и приглашения в звонки.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Access {
    /// Открытый ключ сервера, hex.
    pub k: String,
    /// Личный код клиента.
    pub t: String,
    /// Приглашения в звонки (часть ссылки после /join/).
    pub c: Vec<String>,
}
impl Access {
    pub fn encode(&self) -> String { format!("lastcall://{}", B64.encode(serde_json::to_vec(self).unwrap())) }
    pub fn decode(s: &str) -> Result<Self, String> {
        let s = s.trim().strip_prefix("lastcall://").ok_or("Это не ссылка LastCall")?.trim_end_matches('/');
        let raw = B64.decode(s).map_err(|_| "Ссылка повреждена или скопирована не полностью")?;
        let a: Access = serde_json::from_slice(&raw).map_err(|_| "Ссылка повреждена")?;
        if crate::unhex(&a.k).map(|k| k.len()) != Some(32) || a.t.is_empty() || a.c.is_empty() { return Err("В ссылке не хватает данных".into()); }
        Ok(a)
    }
}
/// Код приглашения из ссылки на звонок VK Teams или из голого кода.
pub fn call_hash(s: &str) -> Option<String> {
    let s = s.trim();
    let h = if let Some(i) = s.find("call_id=") { s[i + 8..].split('&').next()? }
        else if let Some(i) = s.find("/join/") { s[i + 6..].split(['?', '#', '/']).next()? }
        else { s };
    (h.len() >= 8 && h.len() <= 128 && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| h.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links() {
        let a = Access { k: "ab".repeat(32), t: "tok".into(), c: vec!["abcdefgh".into()] };
        assert_eq!(Access::decode(&format!(" {}\n", a.encode())).unwrap(), a);
        assert!(Access::decode("lastcall://xx").is_err());
        assert!(Access::decode("https://a").is_err());
        for s in ["https://calls.myteam.mail.ru/join/abc_DEF-123", "https://myteam.mail.ru/webim/vkcalls.html?saas=1&call_id=abc_DEF-123&x=1", "abc_DEF-123"] {
            assert_eq!(call_hash(s).as_deref(), Some("abc_DEF-123"));
        }
        assert_eq!(call_hash("https://evil/?a b"), None);
    }
}
