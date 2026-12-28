//! Файлы приложений, которые владелец присылает боту. Сервер хранит их рядом с базой,
//! бот раздаёт клиентам, а приложения скачивают обновление прямо через туннель.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Виды файлов: телефоны по архитектуре, админка и Windows.
pub const KINDS: [(&str, &str); 5] = [
    ("android-arm64", "Android"),
    ("android-armv7", "Android, старые телефоны"),
    ("android-x86_64", "Android, эмуляторы и планшеты x86"),
    ("windows", "Windows"),
    ("admin", "Админка"),
];
pub fn title(kind: &str) -> &'static str { KINDS.iter().find(|k| k.0 == kind).map_or("Приложение", |k| k.1) }

#[derive(Clone)]
pub struct File { pub kind: String, pub version: String, pub name: String, pub data: Arc<Vec<u8>>, pub tg: String, pub sha256: String }

pub struct Apps { dir: PathBuf, files: Mutex<BTreeMap<String, File>> }

/// Номер версии вида 0.3.0 для сравнения.
pub fn newer(a: &str, b: &str) -> bool {
    let p = |s: &str| s.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    p(a) > p(b)
}

/// Что за файл и какой он версии. В APK версия записана в имени файла внутри архива
/// (`assets/lastcall-client-0.3.0`), а имена в оглавлении ZIP не сжимаются; в программе для Windows —
/// строкой `LASTCALL-APP:windows:0.3.0;`.
pub fn identify(name: &str, data: &[u8]) -> Option<(String, String)> {
    let find = |pat: &[u8]| data.windows(pat.len()).position(|w| w == pat);
    // Версия — цифры и точки сразу за меткой.
    let tail = |at: usize, _stop: &[u8]| -> String {
        let rest = &data[at..data.len().min(at + 24)];
        let end = rest.iter().position(|c| !(c.is_ascii_digit() || *c == b'.')).unwrap_or(rest.len());
        String::from_utf8_lossy(&rest[..end]).trim_end_matches('.').to_string()
    };
    let lower = name.to_lowercase();
    if lower.ends_with(".apk") {
        if let Some(i) = find(b"assets/lastcall-admin-") { return Some(("admin".into(), tail(i + 22, b"\0/PK\x01\x02 "))); }
        let i = find(b"assets/lastcall-client-")?;
        let v = tail(i + 23, b"\0/PK\x01\x02 ");
        let kind = if find(b"lib/arm64-v8a/").is_some() { "android-arm64" } else if find(b"lib/armeabi-v7a/").is_some() { "android-armv7" } else if find(b"lib/x86_64/").is_some() { "android-x86_64" } else { return None };
        return Some((kind.into(), v));
    }
    if lower.ends_with(".exe") {
        let i = find(b"LASTCALL-APP:windows:")?;
        return Some(("windows".into(), tail(i + 21, b";")));
    }
    None
}

impl Apps {
    pub fn open(db_path: &str) -> Apps {
        let dir = PathBuf::from(db_path).parent().map(|p| p.join("apps")).unwrap_or_else(|| "apps".into());
        std::fs::create_dir_all(&dir).ok();
        let mut files = BTreeMap::new();
        for (kind, _) in KINDS {
            let (Ok(data), Ok(meta)) = (std::fs::read(dir.join(kind)), std::fs::read_to_string(dir.join(format!("{kind}.txt")))) else { continue };
            let mut m = meta.lines();
            let (version, name, tg) = (m.next().unwrap_or("").to_string(), m.next().unwrap_or("").to_string(), m.next().unwrap_or("").to_string());
            let sha256 = lastcall_core::sha256(&data);
            files.insert(kind.to_string(), File { kind: kind.into(), version, name, data: Arc::new(data), tg, sha256 });
        }
        Apps { dir, files: Mutex::new(files) }
    }
    pub fn get(&self, kind: &str) -> Option<File> { self.files.lock().unwrap().get(kind).cloned() }
    pub fn list(&self) -> Vec<File> { self.files.lock().unwrap().values().cloned().collect() }
    /// Версии для приветствия приложению: вид → версия.
    pub fn versions(&self) -> BTreeMap<String, lastcall_core::noise::AppInfo> { self.files.lock().unwrap().iter().map(|(k, f)| (k.clone(), lastcall_core::noise::AppInfo { version: f.version.clone(), size: f.data.len() as u64, sha256: f.sha256.clone() })).collect() }
    pub fn put(&self, kind: &str, version: &str, name: &str, data: Vec<u8>, tg: &str) -> Result<(), String> {
        let tmp = self.dir.join(format!("{kind}.new"));
        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, self.dir.join(kind)).map_err(|e| e.to_string())?;
        std::fs::write(self.dir.join(format!("{kind}.txt")), format!("{version}\n{name}\n{tg}\n")).map_err(|e| e.to_string())?;
        let sha256 = lastcall_core::sha256(&data);
        self.files.lock().unwrap().insert(kind.into(), File { kind: kind.into(), version: version.into(), name: name.into(), data: Arc::new(data), tg: tg.into(), sha256 });
        Ok(())
    }
}

/// Кусок файла для отправки внутри туннеля: 0x01, длина вида, вид, смещение (4 байта), данные.
pub const CHUNK: usize = 1000;
pub fn chunk(kind: &str, off: usize, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(CHUNK + 32);
    v.push(1);
    v.push(kind.len() as u8);
    v.extend(kind.as_bytes());
    v.extend((off as u32).to_be_bytes());
    v.extend(&data[off..data.len().min(off + CHUNK)]);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifies() {
        let mut apk = b"PK\x03\x04....PK\x01\x02 ".to_vec();
        apk.extend(b"lib/armeabi-v7a/liblastcall.soPK\x01\x02assets/lastcall-client-0.3.0\x75\x0aPK\x05\x06");
        assert_eq!(identify("LastCall.apk", &apk), Some(("android-armv7".into(), "0.3.0".into())));
        assert_eq!(identify("x.apk", b"PKassets/lastcall-admin-1.2.10PK"), Some(("admin".into(), "1.2.10".into())));
        assert_eq!(identify("LastCall.exe", b"MZ....LASTCALL-APP:windows:0.3.1;..."), Some(("windows".into(), "0.3.1".into())));
        assert_eq!(identify("other.apk", b"PK"), None);
        assert!(newer("0.10.0", "0.9.9") && !newer("0.3.0", "0.3.0"));
    }
}
