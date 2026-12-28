//! Клиент для Linux: проверка сервера и замеры скорости. Поднимает интерфейс `lctest0`.
use lastcall::{Client, Config, Status};
use std::time::Duration;
fn main() {
    #[cfg(feature = "log")]
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_writer(std::io::stderr).with_ansi(false).init();
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 2 { eprintln!("lastcall-cli <ссылка> [auto|relay|video] [метка устройства]"); std::process::exit(2); }
    let key = std::env::var("LASTCALL_KEY").unwrap_or_else(|_| lastcall_core::hex(&lastcall_core::noise::keypair().0));
    let tun = std::env::var("LASTCALL_TUN").unwrap_or("lctest0".into());
    let c = Client::start(Config { link: a[1].clone(), key, hw: a.get(3).cloned().unwrap_or("cli".into()), name: "Linux".into(), calls: vec![], mode: a.get(2).cloned().unwrap_or("auto".into()), vk: std::env::var("LASTCALL_VK_TOKEN").ok().map(|t| { let (t, u) = t.split_once(':').expect("токен:id"); lastcall_core::vk::Account::login(t, u.parse().unwrap(), 0).unwrap_or_else(|e| { eprintln!("VK: {e}"); std::process::exit(1) }) }) }).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
    // По Ctrl+C и kill выходим из звонка как положено, иначе VK ещё минуты держит «призрака».
    static QUIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    extern "C" fn quit(_: libc::c_int) { QUIT.store(true, std::sync::atomic::Ordering::Relaxed); }
    unsafe { libc::signal(libc::SIGTERM, quit as *const () as libc::sighandler_t); libc::signal(libc::SIGINT, quit as *const () as libc::sighandler_t); }
    let mut up = false;
    let mut leaving: Option<std::time::Instant> = None;
    loop {
        if QUIT.load(std::sync::atomic::Ordering::Relaxed) && leaving.is_none() { leaving = Some(std::time::Instant::now()); c.stop(); }
        if leaving.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) { std::process::exit(0); }
        let Some(s) = c.next(Duration::from_millis(200)) else { continue };
        if !matches!(s, Status::Traffic { .. }) || std::env::var_os("VERBOSE").is_some() { println!("{}", serde_json::to_string(&s).unwrap()); }
        match s {
            Status::Connected { w, .. } if !up => {
                up = true;
                c.set_tun(lastcall_core::sys::open_tun(&tun).expect("нужны права root"));
                let run = |s: String| std::process::Command::new("sh").args(["-c", &s]).status().is_ok_and(|s| s.success());
                assert!(run(format!("ip addr add {}/16 dev {tun} && ip link set {tun} mtu {} up", w.ip, lastcall_core::wire::MTU)));
                // Для проверки обновлений: LASTCALL_DOWNLOAD=вид:путь
                if let Some((k, p)) = std::env::var("LASTCALL_DOWNLOAD").ok().and_then(|x| x.split_once(':').map(|(a, b)| (a.to_string(), b.to_string()))) { c.download(&k, &p); }
            }
            Status::Stopped if leaving.is_some() => { std::thread::sleep(Duration::from_millis(500)); std::process::exit(0) }
            Status::Denied { .. } | Status::Stopped => std::process::exit(3),
            _ => {}
        }
    }
}
