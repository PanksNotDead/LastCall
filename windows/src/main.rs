//! LastCall для Windows: окно с кнопкой и значок у часов. Ядро то же, что на телефоне;
//! интерфейс VPN — Wintun, маршруты — системными командами.
#![cfg_attr(windows, windows_subsystem = "windows")]

/// Метка версии: по ней сервер узнаёт присланный боту файл. Лежит в программе как есть, байтами.
const MARK_TEXT: &str = concat!("LASTCALL-APP:windows:", env!("CARGO_PKG_VERSION"), ";");
const fn bytes<const N: usize>(s: &str) -> [u8; N] { let b = s.as_bytes(); let mut a = [0u8; N]; let mut i = 0; while i < N { a[i] = b[i]; i += 1; } a }
#[used]
#[no_mangle]
pub static LASTCALL_MARK: [u8; MARK_TEXT.len()] = bytes::<{ MARK_TEXT.len() }>(MARK_TEXT);

#[cfg(windows)] mod fence;
#[cfg(windows)] mod login;
#[cfg(windows)] mod net;
#[cfg(windows)] mod store;
#[cfg(windows)] mod core;
#[cfg(windows)] mod ui;

#[cfg(windows)]
fn main() {
    std::hint::black_box(&LASTCALL_MARK);
    let a: Vec<String> = std::env::args().collect();
    store::cleanup();
    // Вход в VK — отдельным окном: LastCall.exe --vk-login <файл ответа>
    if a.get(1).map(|s| s.as_str()) == Some("--vk-login") { std::process::exit(login::run(a.get(2).cloned().unwrap_or_default())); }
    // Проверка без окна: LastCall.exe --test <ссылка> <режим> <журнал> <секунд>
    // Для проверки: может ли сама программа выйти в сеть мимо туннеля, пока стоит защита от утечек
    // (так она переподключается). Код выхода 0 — может.
    if a.get(1).map(|s| s.as_str()) == Some("--net-check") {
        net::keep_bypass(0);
        let ok = a.get(2).and_then(|x| x.parse().ok()).map(|addr| lastcall_core::sys::tcp(&addr, std::time::Duration::from_secs(6)).is_ok()).unwrap_or(false);
        std::process::exit(if ok { 0 } else { 1 });
    }
    if a.get(1).map(|s| s.as_str()) == Some("--test") {
        let code = core::test(a.get(2).cloned().unwrap_or_default(), a.get(3).cloned().unwrap_or("auto".into()), a.get(4).cloned().unwrap_or("lastcall-test.log".into()), a.get(5).and_then(|s| s.parse().ok()).unwrap_or(60));
        std::process::exit(code);
    }
    // Окно ведёт журнал всегда: по нему видно, почему связь прервалась.
    store::journal();
    if std::env::var_os("LASTCALL_TRACE").is_none() { std::env::set_var("LASTCALL_TRACE", "1"); }
    if let Err(e) = ui::run() { ui::fatal(&e); }
}

#[cfg(not(windows))]
fn main() { eprintln!("LastCall для Windows собирается только под Windows ({})", MARK_TEXT); std::hint::black_box(&LASTCALL_MARK); }
