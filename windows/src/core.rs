//! Связь ядра с окном: поток читает состояния ядра, поднимает интерфейс и маршруты,
//! складывает то, что показать, в общее состояние и будит окно.
use crate::{fence::Fence, net, store};
use lastcall::{Client, Config, Status};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Phase { #[default] Off, Busy, On, Denied }

#[derive(Clone, Default)]
pub struct View {
    pub phase: Phase,
    pub text: String,
    pub mode: String,
    pub links: usize,
    pub rtt: u32,
    pub rx: u64,
    pub tx: u64,
    pub until: i64,
    /// Скачивание обновления: (сколько, из скольких).
    pub dl: Option<(u64, u64)>,
    pub dl_error: String,
    pub dl_ready: Option<std::path::PathBuf>,
    /// Работает защита от утечек (весь трафик только через VPN).
    pub fenced: bool,
    pub fence_error: String,
}

pub struct Conn { pub client: Arc<Client> }

/// Описание отказа сервера для человека.
pub fn reason(code: &str) -> String {
    match code {
        "expired" => "Подписка закончилась. Продлите её в боте",
        "blocked" => "Доступ приостановлен. Напишите в поддержку",
        "other_phone" => "Эта ссылка уже работает на другом устройстве. Возьмите в боте новую",
        "limit" => "Подключено больше устройств, чем оплачено",
        "trial_used" => "На этом компьютере пробный период уже был. Оформите подписку в боте",
        "unknown" => "Ссылка больше не действует. Возьмите в боте новую",
        "need_vk" => "VK не пускает гостей. Войдите в свой аккаунт VK ниже",
        "vk_auth" => "Вход в VK устарел. Войдите заново ниже",
        x if !x.is_empty() && !x.chars().all(|c| c.is_ascii_lowercase() || c == '_') => return x.to_string(),
        _ => "Сервер отказал в подключении",
    }.to_string()
}

/// Подключается и ведёт связь в своём потоке. `changed` зовётся при каждом изменении `view`.
pub fn connect(view: Arc<Mutex<View>>, changed: Arc<dyn Fn() + Send + Sync>, log: Option<Arc<Mutex<std::fs::File>>>) -> Result<Conn, String> {
    let s = store::load();
    if s.link.is_empty() { return Err("Сначала вставьте ссылку подключения".into()); }
    let mut net = net::Net::new()?;
    net::keep_bypass(net.index());
    let client = Arc::new(Client::start(Config { link: s.link.clone(), key: s.key.clone(), hw: store::hardware(), name: store::computer(), calls: s.calls.clone(), mode: s.mode.clone(), vk: s.vk.clone() })?);
    { let mut v = view.lock().unwrap(); *v = View { phase: Phase::Busy, text: "Подключаемся".into(), until: s.until, ..Default::default() }; }
    changed();
    let c = client.clone();
    std::thread::Builder::new().name("status".into()).spawn(move || {
        let mut checked = Instant::now();
        // Защита от утечек ставится при первом подключении и держится, пока человек сам не отключит VPN:
        // пока связь восстанавливается, мимо туннеля не уходит ничего, кроме самой связи с VK.
        let mut fence: Option<Fence> = None;
        loop {
            let Some(st) = c.next(Duration::from_secs(1)) else { continue };
            if let Some(l) = &log { use std::io::Write; writeln!(l.lock().unwrap(), "{}", serde_json::to_string(&st).unwrap_or_default()).ok(); }
            if !matches!(st, Status::Traffic { .. } | Status::Download { .. }) { eprintln!("{} {}", store::now(), serde_json::to_string(&st).unwrap_or_default()); }
            let mut save = None;
            {
                let mut v = view.lock().unwrap();
                match st {
                    Status::Connecting { step } => { net.unroute(); if let Some(f) = fence.as_mut() { f.allow_dns(true); } v.phase = Phase::Busy; v.text = step; }
                    Status::Waiting { why, secs } => { net.unroute(); if let Some(f) = fence.as_mut() { f.allow_dns(true); } v.phase = Phase::Busy; v.text = format!("Не получилось: {why}. Повторим через {secs} с"); }
                    Status::Connected { mode, w } => {
                        match net.up(&w.ip) {
                            Ok(Some(p)) => c.set_tun(p),
                            Ok(None) => {}
                            Err(e) => { v.phase = Phase::Denied; v.text = e; drop(v); changed(); c.stop(); continue; }
                        }
                        if let Err(e) = net.route() { v.phase = Phase::Denied; v.text = e; drop(v); changed(); c.stop(); continue; }
                        if fence.is_none() && std::env::var_os("LASTCALL_NO_FENCE").is_none() {
                            match Fence::up(net.luid()) { Ok(f) => { fence = Some(f); v.fence_error.clear(); } Err(e) => v.fence_error = e }
                        }
                        if let Some(f) = fence.as_mut() { f.allow_dns(false); }
                        v.fenced = fence.is_some();
                        v.phase = Phase::On; v.text = "Подключено".into(); v.mode = mode; v.until = w.until;
                        save = Some(w);
                    }
                    Status::Update { w } => { v.until = w.until; save = Some(w); }
                    Status::Traffic { rx, tx, links, rtt } => {
                        (v.rx, v.tx, v.links, v.rtt) = (rx, tx, links, rtt);
                        // Сменилась сеть (Wi-Fi на кабель) — новые сокеты к VK пойдут через новый интерфейс.
                        if checked.elapsed() > Duration::from_secs(10) { checked = Instant::now(); net::keep_bypass(net.index()); }
                    }
                    Status::Denied { code } => { fence = None; v.fenced = false; net.close(); v.phase = Phase::Denied; v.text = reason(&code); }
                    Status::Account { vk } => { let mut s = store::load(); s.vk = vk; store::save(&s); }
                    Status::Download { done, total, .. } => { v.dl = Some((done, total)); v.dl_error.clear(); }
                    Status::Downloaded { path, .. } => { v.dl = None; v.dl_ready = Some(path.into()); }
                    Status::DownloadFailed { why, .. } => { v.dl = None; v.dl_error = why; }
                    Status::Stopped => {
                        fence = None;
                        v.fenced = false;
                        net.close();
                        if v.phase != Phase::Denied { v.phase = Phase::Off; v.text = "Не подключено".into(); }
                        drop(v);
                        changed();
                        return;
                    }
                }
            }
            if let Some(w) = save {
                let mut s = store::load();
                if w.calls.len() == 2 && w.calls.iter().all(|x| !x.is_empty()) { s.calls = w.calls.clone(); }
                s.until = w.until;
                if !w.apps.is_empty() { s.apps = w.apps.clone(); }
                store::save(&s);
            }
            changed();
        }
    }).map_err(|e| e.to_string())?;
    Ok(Conn { client })
}

/// Проверка без окна: подключиться, подержать связь и выйти. Код 0 — было подключение.
pub fn test(link: String, mode: String, log: String, secs: u64) -> i32 {
    let mut s = store::load();
    s.link = link;
    s.mode = mode;
    store::save(&s);
    let f = Arc::new(Mutex::new(std::fs::File::create(&log).expect("журнал")));
    let view = Arc::new(Mutex::new(View::default()));
    let conn = match connect(view.clone(), Arc::new(|| {}), Some(f.clone())) {
        Ok(c) => c,
        Err(e) => { use std::io::Write; writeln!(f.lock().unwrap(), "ошибка: {e}").ok(); return 2; }
    };
    let end = Instant::now() + Duration::from_secs(secs);
    let mut was_on = false;
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(500));
        let p = view.lock().unwrap().phase;
        was_on |= p == Phase::On;
        if p == Phase::Denied { break; }
    }
    conn.client.stop();
    std::thread::sleep(Duration::from_secs(3));
    if was_on { 0 } else { 1 }
}
