//! Клиент для Linux: проверка сервера и замеры скорости. Поднимает интерфейс `lctest0`.
use lastcall::{Client, Config, Status};
use std::time::Duration;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 2 { eprintln!("lastcall-cli <ссылка> [auto|relay|video] [метка устройства]"); std::process::exit(2); }
    let key = std::env::var("LASTCALL_KEY").unwrap_or_else(|_| lastcall_core::hex(&lastcall_core::noise::keypair().0));
    let tun = std::env::var("LASTCALL_TUN").unwrap_or("lctest0".into());
    let c = Client::start(Config { link: a[1].clone(), key, hw: a.get(3).cloned().unwrap_or("cli".into()), name: "Linux".into(), calls: vec![], mode: a.get(2).cloned().unwrap_or("auto".into()), vk: std::env::var("LASTCALL_VK_TOKEN").ok().map(|t| { let (t, u) = t.split_once(':').expect("токен:id"); lastcall_core::vk::Account::login(t, u.parse().unwrap(), 0).unwrap_or_else(|e| { eprintln!("VK: {e}"); std::process::exit(1) }) }) }).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
    let mut up = false;
    loop {
        let Some(s) = c.next(Duration::from_secs(3600)) else { continue };
        if !matches!(s, Status::Traffic { .. }) || std::env::var_os("VERBOSE").is_some() { println!("{}", serde_json::to_string(&s).unwrap()); }
        match s {
            Status::Connected { w, .. } if !up => {
                up = true;
                c.set_tun(lastcall_core::sys::open_tun(&tun).expect("нужны права root"));
                let run = |s: String| std::process::Command::new("sh").args(["-c", &s]).status().is_ok_and(|s| s.success());
                assert!(run(format!("ip addr add {}/16 dev {tun} && ip link set {tun} mtu {} up", w.ip, lastcall_core::wire::MTU)));
            }
            Status::Denied { .. } | Status::Stopped => std::process::exit(3),
            _ => {}
        }
    }
}
