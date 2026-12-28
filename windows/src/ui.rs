//! Окно и значок у часов. Закрытие окна прячет его: LastCall продолжает работать у часов.
use crate::core::{self, Conn, Phase, View};
use crate::store;
use native_windows_gui as nwg;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub fn fatal(e: &str) { nwg::init().ok(); nwg::error_message("LastCall", e); }

const MODES: [(&str, &str); 3] = [("auto", "Режим: автоматически"), ("relay", "Режим: только ретрансляторы (быстрее)"), ("video", "Режим: только видео (запасной)")];

#[derive(Default)]
struct Ui {
    window: nwg::Window,
    title: nwg::Label,
    button: nwg::Button,
    status: nwg::Label,
    detail: nwg::Label,
    until: nwg::Label,
    mode: nwg::ComboBox<String>,
    paste: nwg::Button,
    update: nwg::Button,
    hint: nwg::Label,
    notice: nwg::Notice,
    tray: nwg::TrayNotification,
    menu: nwg::Menu,
    m_open: nwg::MenuItem,
    m_toggle: nwg::MenuItem,
    m_exit: nwg::MenuItem,
    fonts: Vec<nwg::Font>,
    icon: Option<nwg::Icon>,
}

struct State { conn: Option<Conn>, view: Arc<Mutex<View>>, installing: bool }

fn font(size: u32, weight: u32) -> Result<nwg::Font, String> {
    let mut f = nwg::Font::default();
    nwg::Font::builder().family("Segoe UI").size(size).weight(weight).build(&mut f).map_err(|e| e.to_string())?;
    Ok(f)
}

pub fn run() -> Result<(), String> {
    nwg::init().map_err(|e| e.to_string())?;
    let e = |x: nwg::NwgError| x.to_string();
    let mut u = Ui::default();
    u.icon = nwg::EmbedResource::load(None).ok().and_then(|r| r.icon(1, None));
    u.fonts = vec![font(34, 700)?, font(24, 600)?, font(18, 400)?, font(15, 400)?];
    let (big, btn, text, small) = (&u.fonts[0], &u.fonts[1], &u.fonts[2], &u.fonts[3]);
    nwg::Window::builder().size((400, 540)).center(true).title("LastCall").icon(u.icon.as_ref()).flags(nwg::WindowFlags::WINDOW | nwg::WindowFlags::VISIBLE).build(&mut u.window).map_err(e)?;
    nwg::Label::builder().text("LastCall").parent(&u.window).position((24, 16)).size((352, 48)).font(Some(big)).build(&mut u.title).map_err(e)?;
    nwg::Button::builder().text("Подключить").parent(&u.window).position((24, 76)).size((352, 84)).font(Some(btn)).build(&mut u.button).map_err(e)?;
    nwg::Label::builder().text("").parent(&u.window).position((24, 172)).size((352, 56)).font(Some(text)).h_align(nwg::HTextAlign::Center).build(&mut u.status).map_err(e)?;
    nwg::Label::builder().text("").parent(&u.window).position((24, 230)).size((352, 44)).font(Some(small)).h_align(nwg::HTextAlign::Center).build(&mut u.detail).map_err(e)?;
    nwg::Label::builder().text("").parent(&u.window).position((24, 282)).size((352, 44)).font(Some(text)).build(&mut u.until).map_err(e)?;
    let s = store::load();
    let at = MODES.iter().position(|m| m.0 == s.mode).unwrap_or(0);
    nwg::ComboBox::builder().collection(MODES.iter().map(|m| m.1.to_string()).collect()).selected_index(Some(at)).parent(&u.window).position((24, 334)).size((352, 30)).font(Some(small)).build(&mut u.mode).map_err(e)?;
    nwg::Button::builder().text("Вставить ссылку из буфера обмена").parent(&u.window).position((24, 376)).size((352, 40)).font(Some(small)).build(&mut u.paste).map_err(e)?;
    nwg::Button::builder().text("").parent(&u.window).position((24, 424)).size((352, 40)).font(Some(small)).build(&mut u.update).map_err(e)?;
    nwg::Label::builder().text("Если закрыть окно, LastCall останется у часов.").parent(&u.window).position((24, 476)).size((352, 24)).font(Some(small)).build(&mut u.hint).map_err(e)?;
    nwg::Notice::builder().parent(&u.window).build(&mut u.notice).map_err(e)?;
    nwg::TrayNotification::builder().parent(&u.window).icon(u.icon.as_ref()).tip(Some("LastCall")).build(&mut u.tray).map_err(e)?;
    nwg::Menu::builder().popup(true).parent(&u.window).build(&mut u.menu).map_err(e)?;
    nwg::MenuItem::builder().text("Открыть").parent(&u.menu).build(&mut u.m_open).map_err(e)?;
    nwg::MenuItem::builder().text("Подключить").parent(&u.menu).build(&mut u.m_toggle).map_err(e)?;
    nwg::MenuItem::builder().text("Выйти").parent(&u.menu).build(&mut u.m_exit).map_err(e)?;

    let ui = Rc::new(u);
    let st = Rc::new(RefCell::new(State { conn: None, view: Arc::new(Mutex::new(View::default())), installing: false }));
    refresh(&ui, &st);
    // После обновления или если при выходе был подключён — подключаемся сами.
    let again = std::env::args().any(|a| a == "--updated") || s.on;
    if again && !s.link.is_empty() { toggle(&ui, &st); }

    let (u2, s2) = (ui.clone(), st.clone());
    let handler = nwg::full_bind_event_handler(&ui.window.handle, move |evt, data, h| {
        let (u, s) = (&u2, &s2);
        match evt {
            nwg::Event::OnNotice if h == u.notice.handle => refresh(u, s),
            nwg::Event::OnButtonClick if h == u.button.handle => toggle(u, s),
            nwg::Event::OnButtonClick if h == u.paste.handle => paste(u, s),
            nwg::Event::OnButtonClick if h == u.update.handle => update(u, s),
            nwg::Event::OnComboxBoxSelection if h == u.mode.handle => {
                let i = u.mode.selection().unwrap_or(0);
                let mut c = store::load(); c.mode = MODES[i].0.into(); store::save(&c);
                if s.borrow().conn.is_some() { nwg::modal_info_message(&u.window, "LastCall", "Режим применится при следующем подключении."); }
            }
            nwg::Event::OnWindowClose if h == u.window.handle => {
                if let nwg::EventData::OnWindowClose(d) = data { d.close(false); }
                u.window.set_visible(false);
            }
            nwg::Event::OnMousePress(nwg::MousePressEvent::MousePressLeftUp) if h == u.tray.handle => { u.window.set_visible(true); u.window.set_focus(); }
            nwg::Event::OnContextMenu if h == u.tray.handle => { let (x, y) = nwg::GlobalCursor::position(); u.menu.popup(x, y); }
            nwg::Event::OnMenuItemSelected if h == u.m_open.handle => { u.window.set_visible(true); u.window.set_focus(); }
            nwg::Event::OnMenuItemSelected if h == u.m_toggle.handle => toggle(u, s),
            nwg::Event::OnMenuItemSelected if h == u.m_exit.handle => quit(u, s, true),
            _ => {}
        }
    });
    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
    Ok(())
}

fn on(st: &Rc<RefCell<State>>) -> bool { let p = st.borrow().view.lock().unwrap().phase; p == Phase::On || p == Phase::Busy }

fn toggle(u: &Rc<Ui>, st: &Rc<RefCell<State>>) {
    if on(st) {
        if let Some(c) = st.borrow_mut().conn.take() { c.client.stop(); }
        let mut s = store::load(); s.on = false; store::save(&s);
        return;
    }
    let sender = u.notice.sender();
    let view = st.borrow().view.clone();
    match core::connect(view, Arc::new(move || sender.notice()), None) {
        Ok(c) => { st.borrow_mut().conn = Some(c); let mut s = store::load(); s.on = true; store::save(&s); }
        Err(e) => nwg::modal_error_message(&u.window, "LastCall", &e).ignore(),
    }
    refresh(u, st);
}
trait Ignore { fn ignore(self); }
impl Ignore for nwg::MessageChoice { fn ignore(self) {} }

fn paste(u: &Rc<Ui>, st: &Rc<RefCell<State>>) {
    let t = nwg::Clipboard::data_text(&u.window).unwrap_or_default();
    let Some(i) = t.find("lastcall://") else { nwg::modal_info_message(&u.window, "LastCall", "В буфере обмена нет ссылки lastcall://. Скопируйте её из бота."); return; };
    let link = t[i..].split_whitespace().next().unwrap_or("").to_string();
    if let Err(e) = lastcall_core::link::Access::decode(&link) { nwg::modal_error_message(&u.window, "LastCall", &e).ignore(); return; }
    let mut s = store::load();
    if !s.link.is_empty() && s.link != link {
        let p = nwg::MessageParams { title: "LastCall", content: "Заменить сохранённое подключение новой ссылкой?", buttons: nwg::MessageButtons::YesNo, icons: nwg::MessageIcons::Question };
        if nwg::modal_message(&u.window, &p) != nwg::MessageChoice::Yes { return; }
    }
    if let Some(c) = st.borrow_mut().conn.take() { c.client.stop(); }
    s.link = link; s.calls.clear(); s.until = 0;
    store::save(&s);
    nwg::modal_info_message(&u.window, "LastCall", "Ссылка сохранена. Нажмите «Подключить».");
    refresh(u, st);
}

/// Версия на сервере новее нашей — или пусто.
fn offered() -> String {
    let s = store::load();
    s.apps.get("windows").map(|a| a.version.clone()).filter(|v| newer(v, env!("CARGO_PKG_VERSION"))).unwrap_or_default()
}
fn newer(a: &str, b: &str) -> bool { let p = |s: &str| s.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>(); p(a) > p(b) }

fn update(u: &Rc<Ui>, st: &Rc<RefCell<State>>) {
    let ready = st.borrow().view.lock().unwrap().dl_ready.clone();
    if let Some(p) = ready { return install(u, st, &p); }
    let s = st.borrow();
    let Some(c) = s.conn.as_ref().filter(|_| s.view.lock().unwrap().phase == Phase::On) else { nwg::modal_info_message(&u.window, "LastCall", "Обновление скачивается через LastCall: сначала подключитесь."); return; };
    let path = std::env::temp_dir().join(format!("LastCall-{}.exe", offered()));
    { let mut v = s.view.lock().unwrap(); v.dl = Some((0, 0)); v.dl_error.clear(); }
    c.client.download("windows", &path.to_string_lossy());
    drop(s);
    refresh(u, st);
}
fn install(u: &Rc<Ui>, st: &Rc<RefCell<State>>, p: &std::path::Path) {
    if st.borrow().installing { return; }
    st.borrow_mut().installing = true;
    // Новая версия сама подключится: --updated.
    quit(u, st, false);
    if let Err(e) = store::replace_self(p) { nwg::error_message("LastCall", &format!("Обновить не удалось: {e}")); }
    nwg::stop_thread_dispatch();
}

fn quit(u: &Rc<Ui>, st: &Rc<RefCell<State>>, stop: bool) {
    if let Some(c) = st.borrow_mut().conn.take() {
        c.client.stop();
        // Даём ядру выйти из звонка и убрать маршруты.
        for _ in 0..30 { std::thread::sleep(std::time::Duration::from_millis(100)); if st.borrow().view.lock().unwrap().phase == Phase::Off { break; } }
    }
    u.tray.set_visibility(false);
    if stop { nwg::stop_thread_dispatch(); }
}

fn refresh(u: &Rc<Ui>, st: &Rc<RefCell<State>>) {
    let s = st.borrow();
    let v = s.view.lock().unwrap().clone();
    let link = !store::load().link.is_empty();
    let busy = v.phase == Phase::On || v.phase == Phase::Busy;
    u.button.set_text(if busy { "Отключить" } else { "Подключить" });
    u.button.set_enabled(link);
    u.m_toggle.set_enabled(link);
    u.status.set_text(&if !link { "Вставьте ссылку подключения из бота".to_string() } else if v.phase == Phase::Off { "Не подключено".to_string() } else { v.text.clone() });
    u.detail.set_text(&if v.phase == Phase::On { format!("{}{}\r\nПринято {}, отправлено {}", if v.mode == "video" { "Видео".to_string() } else { format!("Ретрансляторы, каналов: {}", v.links) }, if v.rtt > 0 && v.rtt < 9000 { format!(", {} мс", v.rtt) } else { String::new() }, size(v.rx), size(v.tx)) } else { String::new() });
    let now = lastcall_core::unix_ms() as i64 / 1000;
    let until = if v.until != 0 { v.until } else { store::load().until };
    u.until.set_text(&if until == 0 { if v.phase == Phase::On { "Доступ бессрочный".into() } else { "Срок появится после подключения".into() } } else if until < now { "Подписка закончилась".into() } else { format!("Подписка до {}", date(until)) });
    u.tray.set_tip(&format!("LastCall: {}", if v.phase == Phase::On { "подключено" } else if busy { "подключаемся" } else { "не подключено" }));
    let off = offered();
    u.update.set_visible(!off.is_empty() || v.dl.is_some() || v.dl_ready.is_some());
    u.update.set_text(&match (&v.dl, &v.dl_ready) {
        (_, Some(_)) => "Обновление скачано — установить".to_string(),
        (Some((d, t)), _) => if *t > 0 { format!("Скачиваем обновление: {} %", d * 100 / t) } else { "Скачиваем обновление…".to_string() },
        _ if !v.dl_error.is_empty() => format!("Не скачалось: {}. Повторить", v.dl_error),
        _ => format!("Обновить до {off}"),
    });
    let ready = v.dl_ready.clone();
    drop(s);
    // Скачалось — ставим сразу, если окно открыто; иначе по кнопке.
    if let Some(p) = ready { if u.window.visible() && !st.borrow().installing { install(u, st, &p); } }
}

fn size(b: u64) -> String { if b < 1 << 20 { format!("{} КБ", b >> 10) } else if b < 1 << 30 { format!("{:.1} МБ", b as f64 / 1048576.0) } else { format!("{:.2} ГБ", b as f64 / 1073741824.0) } }
fn date(t: i64) -> String {
    // Дата по Гринвичу + 3 часа (Москва): для срока подписки этого достаточно.
    let d = (t + 3 * 3600).div_euclid(86400);
    let (y, m, day) = civil(d);
    const M: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
    format!("{day} {} {y}", M[(m - 1) as usize])
}
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}
