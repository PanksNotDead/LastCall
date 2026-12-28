//! Настройки в %APPDATA%\LastCall\settings.json.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Settings {
    #[serde(default)] pub link: String,
    #[serde(default)] pub key: String,
    #[serde(default)] pub calls: Vec<String>,
    #[serde(default)] pub mode: String,
    #[serde(default)] pub until: i64,
    #[serde(default)] pub vk: Option<lastcall_core::vk::Account>,
    /// Что лежит на сервере: вид → версия.
    #[serde(default)] pub apps: std::collections::BTreeMap<String, lastcall_core::noise::AppInfo>,
    /// Был подключён при выходе — подключиться снова при запуске.
    #[serde(default)] pub on: bool,
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir());
    let d = base.join("LastCall");
    std::fs::create_dir_all(&d).ok();
    d
}
fn file() -> PathBuf { dir().join("settings.json") }

pub fn load() -> Settings {
    let mut s: Settings = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if s.key.is_empty() { s.key = lastcall_core::hex(&lastcall_core::noise::keypair().0); save(&s); }
    if s.mode.is_empty() { s.mode = "auto".into(); }
    s
}
pub fn save(s: &Settings) {
    let tmp = dir().join("settings.json.new");
    if std::fs::write(&tmp, serde_json::to_vec_pretty(s).unwrap_or_default()).is_ok() { std::fs::rename(&tmp, file()).ok(); }
}

/// Команда без мелькающего окна консоли.
pub fn quiet(cmd: &str, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let o = std::process::Command::new(cmd).args(args).creation_flags(0x0800_0000).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).to_string())
}

/// Метка компьютера: сервер по ней не даёт брать пробный период дважды.
pub fn hardware() -> String {
    let out = quiet("reg", &["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"]).unwrap_or_default();
    let id = out.split_whitespace().last().unwrap_or("").to_string();
    if id.is_empty() { return String::new(); }
    lastcall_core::sha256(format!("lastcall-windows:{id}").as_bytes())[..32].to_string()
}
pub fn computer() -> String { format!("Windows {}", std::env::var("COMPUTERNAME").unwrap_or_default()) }

/// После обновления остаётся старая программа: убираем.
pub fn cleanup() {
    if let Ok(me) = std::env::current_exe() { std::fs::remove_file(me.with_extension("old.exe")).ok(); }
}
/// Ставит скачанное обновление вместо себя и запускает его.
pub fn replace_self(new: &std::path::Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = me.with_extension("old.exe");
    std::fs::remove_file(&old).ok();
    std::fs::rename(&me, &old).map_err(|e| format!("не удалось освободить место: {e}"))?;
    if let Err(e) = std::fs::copy(new, &me) { std::fs::rename(&old, &me).ok(); return Err(format!("не удалось записать новую версию: {e}")); }
    std::fs::remove_file(new).ok();
    std::process::Command::new(&me).arg("--updated").spawn().map_err(|e| e.to_string())?;
    Ok(())
}
