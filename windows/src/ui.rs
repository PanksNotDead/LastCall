//! Окно в стиле приложения для телефона: тёмный фон, диск из 48 делений, карточки со строками.
//! Рисуется само (GDI+), без сторонних библиотек интерфейса. Закрытие окна прячет его к часам.
use crate::core::{self, Conn, Phase, View};
use crate::store;
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_sys::core::PCWSTR;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
// В GDI+ есть своя константа Ok — здесь нужен обычный Result::Ok.
use std::result::Result::Ok;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// Цвета — как в приложении для телефона (ARGB).
const BG: u32 = 0xFF07040F;
const CARD: u32 = 0xFF120C22;
const LINE: u32 = 0xFF2B2145;
const TEXT: u32 = 0xFFF1EDF9;
const SOFT: u32 = 0xFFB5AACB;
const ACCENT: u32 = 0xFFC88BFF;
const DEEP: u32 = 0xFF5524F5;
const GOOD: u32 = 0xFF55D6A0;
const WARN: u32 = 0xFFFFB75E;
const BAD: u32 = 0xFFFF9C93;
const PRESS: u32 = 0xFF241A42;
const TICK_OFF: u32 = 0xFF3A2D5C;

/// Ширина окна; высота подстраивается под содержимое.
const W: f32 = 330.0;
const H: f32 = 560.0;
const M: f32 = 16.0;
const WM_FIT: u32 = WM_APP + 3;
const WM_TRAY: u32 = WM_APP + 1;
const WM_NOTICE: u32 = WM_APP + 2;
const TIMER: usize = 1;

static HWND_: AtomicIsize = AtomicIsize::new(0);
fn hwnd() -> HWND { HWND_.load(Ordering::Relaxed) as HWND }
/// Из любого потока: «состояние изменилось, перерисуй».
pub fn notice() { unsafe { PostMessageW(hwnd(), WM_NOTICE, 0, 0); } }

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

#[derive(Clone, Copy, PartialEq)]
enum Hit { None, Dial, Row(usize), Welcome }

struct App {
    conn: Option<Conn>,
    view: Arc<Mutex<View>>,
    scale: f32,
    hover: Hit,
    pressed: Hit,
    rows: Vec<(f32, f32, Action)>,
    /// Нижний край нарисованного: под него подгоняется высота окна.
    bottom: f32,
    dial: (f32, f32, f32),
    welcome_btn: (f32, f32, f32, f32),
    lit: f32,
    start: Instant,
    installing: bool,
    logging_in: bool,
    vk_note: String,
    fonts: Fonts,
}
#[derive(Clone, Copy)]
enum Action { Mode, Vk, Paste, Update }

struct Fonts { title: *mut GpFont, head: *mut GpFont, text: *mut GpFont, small: *mut GpFont, dial: *mut GpFont }

thread_local! { static APP: RefCell<Option<App>> = const { RefCell::new(None) }; }
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> { APP.with(|a| a.borrow_mut().as_mut().map(f)) }

pub fn fatal(e: &str) { let t = wide(e); let c = wide("LastCall"); unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_ICONERROR); } }
fn say(text: &str) { let t = wide(text); let c = wide("LastCall"); unsafe { MessageBoxW(hwnd(), t.as_ptr(), c.as_ptr(), MB_ICONINFORMATION); } }
fn ask(text: &str) -> bool { let t = wide(text); let c = wide("LastCall"); unsafe { MessageBoxW(hwnd(), t.as_ptr(), c.as_ptr(), MB_ICONQUESTION | MB_YESNO) == IDYES } }

pub fn run() -> Result<(), String> {
    unsafe {
        let mut token = 0usize;
        let input = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
        if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) != 0 { return Err("GDI+ не запустился".into()); }
        let inst = GetModuleHandleW(std::ptr::null());
        let icon = LoadIconW(inst, 1 as PCWSTR);
        let class = wide("LastCallWindow");
        let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, style: CS_HREDRAW | CS_VREDRAW, lpfnWndProc: Some(proc_), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst, hIcon: icon, hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW), hbrBackground: std::ptr::null_mut(), lpszMenuName: std::ptr::null(), lpszClassName: class.as_ptr(), hIconSm: icon };
        RegisterClassExW(&wc);
        let dc = GetDC(std::ptr::null_mut());
        let scale = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.0;
        ReleaseDC(std::ptr::null_mut(), dc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: (W * scale) as i32, bottom: (H * scale) as i32 };
        AdjustWindowRect(&mut r, style, 0);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let title = wide("LastCall");
        let fonts = Fonts { title: font("Segoe UI Semibold", 21.0 * scale), head: font("Segoe UI Semibold", 16.5 * scale), text: font("Segoe UI", 14.5 * scale), small: font("Segoe UI", 12.0 * scale), dial: font("Segoe UI Semibold", 19.0 * scale) };
        APP.with(|a| *a.borrow_mut() = Some(App { conn: None, view: Arc::new(Mutex::new(View::default())), scale, hover: Hit::None, pressed: Hit::None, rows: vec![], dial: (0.0, 0.0, 0.0), welcome_btn: (0.0, 0.0, 0.0, 0.0), bottom: 0.0, lit: 0.0, start: Instant::now(), installing: false, logging_in: false, vk_note: String::new(), fonts }));
        let h_ = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, (sw - w) / 2, ((sh - h) / 2).max(0), w, h, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if h_.is_null() { return Err("окно не создалось".into()); }
        HWND_.store(h_ as isize, Ordering::Relaxed);
        let dark: BOOL = 1;
        DwmSetWindowAttribute(h_, 20, &dark as *const BOOL as _, 4);
        tray(NIM_ADD, icon, "LastCall");
        ShowWindow(h_, SW_SHOW);
        // После обновления или если при выходе был подключён — подключаемся сами.
        let s = store::load();
        if (std::env::args().any(|a| a == "--updated") || s.on) && !s.link.is_empty() { toggle(); }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 { TranslateMessage(&m); DispatchMessageW(&m); }
        tray(NIM_DELETE, icon, "");
    }
    Ok(())
}

unsafe fn font(family: &str, px: f32) -> *mut GpFont {
    let f = wide(family);
    let mut fam = std::ptr::null_mut();
    if GdipCreateFontFamilyFromName(f.as_ptr(), std::ptr::null_mut(), &mut fam) != 0 { let f = wide("Segoe UI"); GdipCreateFontFamilyFromName(f.as_ptr(), std::ptr::null_mut(), &mut fam); }
    let mut font = std::ptr::null_mut();
    GdipCreateFont(fam, px, FontStyleRegular, UnitPixel, &mut font);
    font
}

unsafe fn tray(op: NOTIFY_ICON_MESSAGE, icon: HICON, tip: &str) {
    let mut d: NOTIFYICONDATAW = std::mem::zeroed();
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd();
    d.uID = 1;
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = icon;
    for (i, c) in tip.encode_utf16().take(127).enumerate() { d.szTip[i] = c; }
    Shell_NotifyIconW(op, &d);
}
fn tray_tip(tip: &str) { unsafe { tray(NIM_MODIFY, LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as PCWSTR), tip); } }

fn show() { unsafe { ShowWindow(hwnd(), SW_SHOW); ShowWindow(hwnd(), SW_RESTORE); SetForegroundWindow(hwnd()); } }

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(h); 0 }
        WM_CLOSE => { ShowWindow(h, SW_HIDE); 0 }
        WM_DESTROY => { PostQuitMessage(0); 0 }
        WM_NOTICE => { changed(); 0 }
        WM_FIT => {
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: w as i32 };
            let mut c: RECT = std::mem::zeroed();
            GetClientRect(h, &mut c);
            r.right = c.right;
            AdjustWindowRect(&mut r, WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, 0);
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(h, std::ptr::null(), 0);
            0
        }
        WM_TIMER => { InvalidateRect(h, std::ptr::null(), 0); 0 }
        WM_MOUSEMOVE => {
            let (x, y) = xy(l);
            let hit = with(|a| a.hit(x, y)).unwrap_or(Hit::None);
            if with(|a| std::mem::replace(&mut a.hover, hit)) != Some(hit) {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut t);
                SetCursor(LoadCursorW(std::ptr::null_mut(), if hit == Hit::None { IDC_ARROW } else { IDC_HAND }));
                InvalidateRect(h, std::ptr::null(), 0);
            }
            0
        }
        WM_SETCURSOR if (l & 0xFFFF) as u32 == HTCLIENT => {
            let hit = with(|a| a.hover).unwrap_or(Hit::None);
            SetCursor(LoadCursorW(std::ptr::null_mut(), if hit == Hit::None { IDC_ARROW } else { IDC_HAND }));
            1
        }
        0x02A3 /* WM_MOUSELEAVE */ => { with(|a| a.hover = Hit::None); InvalidateRect(h, std::ptr::null(), 0); 0 }
        WM_LBUTTONDOWN => { let (x, y) = xy(l); with(|a| a.pressed = a.hit(x, y)); SetCapture(h); InvalidateRect(h, std::ptr::null(), 0); 0 }
        WM_LBUTTONUP => {
            ReleaseCapture();
            let (x, y) = xy(l);
            let (was, now) = with(|a| (std::mem::replace(&mut a.pressed, Hit::None), a.hit(x, y))).unwrap_or((Hit::None, Hit::None));
            InvalidateRect(h, std::ptr::null(), 0);
            if was == now { click(now); }
            0
        }
        WM_TRAY => {
            match (l & 0xFFFF) as u32 {
                WM_LBUTTONUP => show(),
                WM_RBUTTONUP => tray_menu(),
                _ => {}
            }
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
fn xy(l: LPARAM) -> (f32, f32) { ((l & 0xFFFF) as i16 as f32, ((l >> 16) & 0xFFFF) as i16 as f32) }

impl App {
    fn hit(&self, x: f32, y: f32) -> Hit {
        let (cx, cy, r) = self.dial;
        if r > 0.0 && (x - cx).powi(2) + (y - cy).powi(2) <= (r * 0.8).powi(2) { return Hit::Dial; }
        let (bx, by, bw, bh) = self.welcome_btn;
        if bw > 0.0 && x >= bx && x <= bx + bw && y >= by && y <= by + bh { return Hit::Welcome; }
        let s = self.scale;
        for (i, (top, h, _)) in self.rows.iter().enumerate() { if y >= *top && y <= top + h && x >= M * s && x <= (W - M) * s { return Hit::Row(i); } }
        Hit::None
    }
}

fn click(h: Hit) {
    match h {
        Hit::Dial => toggle(),
        Hit::Welcome => paste(),
        Hit::Row(i) => if let Some(a) = with(|a| a.rows.get(i).map(|r| r.2)).flatten() {
            match a { Action::Mode => mode_menu(), Action::Vk => vk(), Action::Paste => paste(), Action::Update => update() }
        },
        Hit::None => {}
    }
}

fn phase() -> Phase { with(|a| a.view.lock().unwrap().phase).unwrap_or_default() }

fn toggle() {
    if matches!(phase(), Phase::On | Phase::Busy) {
        if let Some(c) = with(|a| a.conn.take()).flatten() { c.client.stop(); }
        let mut s = store::load(); s.on = false; store::save(&s);
        return;
    }
    let view = with(|a| a.view.clone()).unwrap();
    match core::connect(view, Arc::new(notice), None) {
        Ok(c) => { with(|a| a.conn = Some(c)); let mut s = store::load(); s.on = true; store::save(&s); }
        Err(e) => say(&e),
    }
    changed();
}

fn clipboard() -> String {
    unsafe {
        use windows_sys::Win32::System::DataExchange::*;
        use windows_sys::Win32::System::Memory::*;
        if OpenClipboard(hwnd()) == 0 { return String::new(); }
        let h = GetClipboardData(13 /* CF_UNICODETEXT */);
        let mut out = String::new();
        if !h.is_null() {
            let p = GlobalLock(h as _) as *const u16;
            if !p.is_null() { let mut n = 0; while *p.add(n) != 0 { n += 1; } out = String::from_utf16_lossy(std::slice::from_raw_parts(p, n)); GlobalUnlock(h as _); }
        }
        CloseClipboard();
        out
    }
}

fn paste() {
    let t = clipboard();
    let Some(i) = t.find("lastcall://") else { say("В буфере обмена нет ссылки lastcall://. Скопируйте её из бота и нажмите ещё раз."); return; };
    let link = t[i..].split_whitespace().next().unwrap_or("").to_string();
    if let Err(e) = lastcall_core::link::Access::decode(&link) { say(&e); return; }
    let mut s = store::load();
    if !s.link.is_empty() && s.link != link && !ask("Заменить сохранённое подключение новой ссылкой?") { return; }
    if let Some(c) = with(|a| a.conn.take()).flatten() { c.client.stop(); }
    s.link = link; s.calls.clear(); s.until = 0;
    store::save(&s);
    changed();
}

fn mode_menu() {
    unsafe {
        let m = CreatePopupMenu();
        let cur = store::load().mode;
        for (i, (k, t)) in [("auto", "Автоматически"), ("relay", "Только ретрансляторы (быстрее)"), ("video", "Только видео (запасной)")].iter().enumerate() {
            let w = wide(t);
            AppendMenuW(m, MF_STRING | if cur == *k { MF_CHECKED } else { 0 }, i + 1, w.as_ptr());
        }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(hwnd());
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, 0, hwnd(), std::ptr::null());
        DestroyMenu(m);
        if r > 0 {
            let mut s = store::load();
            s.mode = ["auto", "relay", "video"][(r - 1) as usize].into();
            store::save(&s);
            if matches!(phase(), Phase::On | Phase::Busy) { say("Режим применится при следующем подключении."); }
            changed();
        }
    }
}

fn tray_menu() {
    unsafe {
        let m = CreatePopupMenu();
        let on = matches!(phase(), Phase::On | Phase::Busy);
        for (id, t) in [(1usize, "Открыть"), (2, if on { "Отключить" } else { "Подключить" }), (4, "Журнал работы"), (3, "Выйти")] { let w = wide(t); AppendMenuW(m, MF_STRING, id, w.as_ptr()); }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(hwnd());
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN, p.x, p.y, 0, hwnd(), std::ptr::null());
        DestroyMenu(m);
        match r { 1 => show(), 2 => if store::load().link.is_empty() { show() } else { toggle() }, 3 => quit(), 4 => { std::process::Command::new("notepad.exe").arg(store::journal_path()).spawn().ok(); } _ => {} }
    }
}

/// Вход в VK — отдельным окном-процессом; затем проверка токена и открытие сеанса звонков.
fn vk() {
    let s = store::load();
    if let Some(a) = &s.vk {
        if ask(&format!("Выйти из аккаунта VK «{}»? Пока VK пускает гостей, подключение работает и без входа.", a.name)) {
            let mut s = store::load(); s.vk = None; store::save(&s);
            std::fs::remove_dir_all(crate::login::data_dir()).ok();
            if matches!(phase(), Phase::On | Phase::Busy) { say("Подключитесь заново, чтобы применить."); }
            changed();
        }
        return;
    }
    if with(|a| std::mem::replace(&mut a.logging_in, true)) == Some(true) { return; }
    with(|a| a.vk_note = "Входим…".into());
    changed();
    std::thread::spawn(|| {
        let out = std::env::temp_dir().join(format!("lastcall-vk-{}.json", std::process::id()));
        std::fs::remove_file(&out).ok();
        let note = (|| -> Result<String, String> {
            let me = std::env::current_exe().map_err(|e| e.to_string())?;
            std::process::Command::new(me).arg("--vk-login").arg(&out).status().map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap_or_default()).unwrap_or_default();
            std::fs::remove_file(&out).ok();
            let Some(t) = v["token"].as_str() else { return Ok(String::new()) };
            let uid: i64 = v["uid"].as_str().and_then(|x| x.parse().ok()).ok_or("VK не назвал номер аккаунта")?;
            let a = lastcall_core::vk::Account::login(t, uid, v["expires"].as_i64().unwrap_or(0)).map_err(|e| e.to_string())?;
            let mut s = store::load(); s.vk = Some(a); store::save(&s);
            Ok(String::new())
        })();
        APP_NOTE.lock().unwrap().replace(note.unwrap_or_else(|e| format!("Не получилось: {e}")));
        notice();
    });
}
static APP_NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Версия на сервере новее нашей — или пусто.
fn offered() -> String {
    let s = store::load();
    s.apps.get("windows").map(|a| a.version.clone()).filter(|v| newer(v, env!("CARGO_PKG_VERSION"))).unwrap_or_default()
}
fn newer(a: &str, b: &str) -> bool { let p = |s: &str| s.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>(); p(a) > p(b) }

fn update() {
    let ready = with(|a| a.view.lock().unwrap().dl_ready.clone()).flatten();
    if let Some(p) = ready { return install(&p); }
    if phase() != Phase::On { say("Обновление скачивается через LastCall: сначала подключитесь."); return; }
    let path = std::env::temp_dir().join(format!("LastCall-{}.exe", offered()));
    with(|a| {
        if let Some(c) = &a.conn { { let mut v = a.view.lock().unwrap(); v.dl = Some((0, 0)); v.dl_error.clear(); } c.client.download("windows", &path.to_string_lossy()); }
    });
    changed();
}
fn install(p: &std::path::Path) {
    if with(|a| std::mem::replace(&mut a.installing, true)) == Some(true) { return; }
    stop_all();
    if let Err(e) = store::replace_self(p) { fatal(&format!("Обновить не удалось: {e}")); }
    unsafe { DestroyWindow(hwnd()); }
}

fn stop_all() {
    if let Some(c) = with(|a| a.conn.take()).flatten() {
        c.client.stop();
        // Даём ядру выйти из звонка, убрать маршруты и фильтры.
        for _ in 0..30 { std::thread::sleep(std::time::Duration::from_millis(100)); if phase() == Phase::Off || phase() == Phase::Denied { break; } }
    }
}
fn quit() { stop_all(); unsafe { DestroyWindow(hwnd()); } }

fn changed() {
    if let Some(n) = APP_NOTE.lock().unwrap().take() { with(|a| { a.logging_in = false; a.vk_note = n; }); }
    let v = with(|a| a.view.lock().unwrap().clone()).unwrap_or_default();
    tray_tip(match v.phase { Phase::On => "LastCall: подключено", Phase::Busy => "LastCall: подключаемся", _ => "LastCall: не подключено" });
    // Скачалось — ставим сразу, если окно на экране.
    if let Some(p) = &v.dl_ready { if unsafe { IsWindowVisible(hwnd()) } != 0 && with(|a| a.installing) == Some(false) { install(p); return; } }
    // Пока идёт подключение, диск крутится.
    unsafe { if v.phase == Phase::Busy || with(|a| (a.lit - if v.phase == Phase::On { 1.0 } else { 0.0 }).abs() > 0.01) == Some(true) { SetTimer(hwnd(), TIMER, 16, None); } }
    unsafe { InvalidateRect(hwnd(), std::ptr::null(), 0); }
}

// ── Рисование ──

struct G(*mut GpGraphics);
impl G {
    unsafe fn fill(&self, c: u32, f: impl FnOnce(*mut GpBrush)) { let mut b = std::ptr::null_mut(); GdipCreateSolidFill(c, &mut b); f(b as *mut GpBrush); GdipDeleteBrush(b as *mut GpBrush); }
    unsafe fn round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: u32, stroke: u32) {
        let mut p = std::ptr::null_mut();
        GdipCreatePath(FillModeAlternate, &mut p);
        let d = r * 2.0;
        GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(p);
        self.fill(fill, |b| { GdipFillPath(self.0, b, p); });
        if stroke != 0 { let mut pen = std::ptr::null_mut(); GdipCreatePen1(stroke, 1.0, UnitPixel, &mut pen); GdipDrawPath(self.0, pen, p); GdipDeletePen(pen); }
        GdipDeletePath(p);
    }
    /// Текст в прямоугольнике с переносом; возвращает высоту.
    unsafe fn text(&self, s: &str, font: *mut GpFont, color: u32, x: f32, y: f32, w: f32, center: bool) -> f32 {
        let t: Vec<u16> = s.encode_utf16().collect();
        let mut fmt = std::ptr::null_mut();
        GdipCreateStringFormat(0, 0, &mut fmt);
        GdipSetStringFormatAlign(fmt, if center { StringAlignmentCenter } else { StringAlignmentNear });
        let r = RectF { X: x, Y: y, Width: w, Height: 1000.0 };
        let mut out = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
        GdipMeasureString(self.0, t.as_ptr(), t.len() as i32, font, &r, fmt, &mut out, std::ptr::null_mut(), std::ptr::null_mut());
        self.fill(color, |b| { GdipDrawString(self.0, t.as_ptr(), t.len() as i32, font, &r, fmt, b); });
        GdipDeleteStringFormat(fmt);
        out.Height
    }
}

fn mix(a: u32, b: u32, k: f32) -> u32 {
    let mut o = 0xFF00_0000;
    for s in [0, 8, 16] { let (p, q) = ((a >> s & 255) as f32, (b >> s & 255) as f32); o |= ((p + (q - p) * k).round() as u32) << s; }
    o
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(h, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(h, &mut rc);
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
    let old = SelectObject(mem, bmp);
    let mut g = std::ptr::null_mut();
    GdipCreateFromHDC(mem, &mut g);
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);
    GdipGraphicsClear(g, BG);
    let animate = with(|a| draw(a, &G(g))).unwrap_or(false);
    GdipDeleteGraphics(g);
    BitBlt(hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(h, &ps);
    if !animate { KillTimer(h, TIMER); }
    // Окно ровно по содержимому: подгоняем высоту после рисования.
    let want = with(|a| a.bottom).unwrap_or(0.0) as i32;
    if want > 0 && (want - rc.bottom).abs() > 2 { PostMessageW(h, WM_FIT, want as usize, 0); }
}

/// Рисует экран; true — нужна анимация.
unsafe fn draw(a: &mut App, g: &G) -> bool {
    let s = a.scale;
    let v = a.view.lock().unwrap().clone();
    let st = store::load();
    let (m, w) = (M * s, (W - 2.0 * M) * s);
    a.rows.clear();
    a.dial = (0.0, 0.0, 0.0);
    a.welcome_btn = (0.0, 0.0, 0.0, 0.0);
    if st.link.is_empty() {
        let mut y = 40.0 * s;
        y += g.text("Подключение", a.fonts.title, TEXT, m, y, w, false) + 10.0 * s;
        y += g.text("Скопируйте ссылку, которую прислал бот или владелец, и нажмите кнопку ниже. Ссылка начинается с lastcall://", a.fonts.text, SOFT, m, y, w, false) + 22.0 * s;
        let bh = 46.0 * s;
        let hot = a.hover == Hit::Welcome;
        g.round(m, y, w, bh, 14.0 * s, if a.pressed == Hit::Welcome { mix(DEEP, 0xFF000000, 0.2) } else if hot { mix(DEEP, ACCENT, 0.15) } else { DEEP }, 0);
        g.text("Вставить ссылку", a.fonts.head, TEXT, m, y + 12.0 * s, w, true);
        a.welcome_btn = (m, y, w, bh);
        a.bottom = y + bh + 40.0 * s;
        return false;
    }
    g.text("LastCall", a.fonts.title, TEXT, m, 10.0 * s, w, false);

    // Диск из 48 делений: при подключении по нему бежит «гудок», на связи он горит целиком.
    let (on, busy) = (v.phase == Phase::On, v.phase == Phase::Busy);
    a.lit += ((if on { 1.0 } else { 0.0 }) - a.lit) * 0.12;
    let (cx, cy, r) = (W / 2.0 * s, 148.0 * s, 92.0 * s);
    a.dial = (cx, cy, r);
    let hot = a.hover == Hit::Dial || a.pressed == Hit::Dial;
    g.fill(if hot { PRESS } else { CARD }, |b| { GdipFillEllipse(g.0, b, cx - r * 0.76, cy - r * 0.76, r * 1.52, r * 1.52); });
    let head = (a.start.elapsed().as_secs_f32() / 1.6).fract() * 48.0;
    for i in 0..48 {
        let ang = std::f32::consts::TAU * i as f32 / 48.0 - std::f32::consts::FRAC_PI_2;
        let mut k = a.lit;
        if busy { let d = (head - i as f32 + 48.0) % 48.0; k = (1.0 - d / 16.0).max(0.0); }
        let mut pen = std::ptr::null_mut();
        GdipCreatePen1(mix(TICK_OFF, if on { GOOD } else { ACCENT }, k), 2.8 * s, UnitPixel, &mut pen);
        GdipSetPenStartCap(pen, LineCapRound);
        GdipSetPenEndCap(pen, LineCapRound);
        let (i_, o_) = (r * (0.87 - 0.02 * k), r * 0.97);
        GdipDrawLine(g.0, pen, cx + ang.cos() * i_, cy + ang.sin() * i_, cx + ang.cos() * o_, cy + ang.sin() * o_);
        GdipDeletePen(pen);
    }
    let label = if on { "Отключить" } else if busy { "Отмена" } else { "Подключить" };
    g.text(label, a.fonts.dial, TEXT, cx - r, cy - 13.0 * s, r * 2.0, true);

    let mut y = cy + r + 14.0 * s;
    let (status, color) = match v.phase { Phase::Off => ("Не подключено".to_string(), TEXT), Phase::On => (v.text.clone(), GOOD), Phase::Denied => (v.text.clone(), BAD), Phase::Busy => (v.text.clone(), TEXT) };
    y += g.text(&status, a.fonts.head, color, m, y, w, true) + 4.0 * s;
    if on {
        let mut d = if v.mode == "video" { "Видео".to_string() } else { format!("Ретрансляторы, {}", plural(v.links as i64, "канал", "канала", "каналов")) };
        if v.rtt > 0 && v.rtt < 9000 { d += &format!(", {} мс", v.rtt); }
        d += &format!("\n↓ {}   ↑ {}", size(v.rx), size(v.tx));
        if v.fenced { d += "\nВесь трафик — только через VPN"; }
        y += g.text(&d, a.fonts.small, SOFT, m, y, w, true);
    }
    if !v.fence_error.is_empty() { y += 4.0 * s + g.text(&format!("Защита от утечек не включилась: {}", v.fence_error), a.fonts.small, WARN, m, y + 4.0 * s, w, true); }
    y = y.max(cy + r + 50.0 * s) + 8.0 * s;

    // Срок.
    let now = lastcall_core::unix_ms() as i64 / 1000;
    let until = if v.until != 0 { v.until } else { st.until };
    let (ut, uc) = if until == 0 { (if on { "Доступ бессрочный".to_string() } else { "Срок появится после подключения".to_string() }, TEXT) } else if until < now { ("Подписка закончилась".to_string(), BAD) } else { let left = until - now; (format!("Подписка до {}{}", date(until), if left < 4 * 86400 { format!("\nОсталось {}", plural(((left + 43200) / 86400).max(1), "день", "дня", "дней")) } else { String::new() }), if left < 4 * 86400 { WARN } else { TEXT }) };
    let pad = 12.0 * s;
    let th = text_height(g, &ut, a.fonts.text, w - 2.0 * pad);
    g.round(m, y, w, th + 2.0 * pad, 14.0 * s, CARD, LINE);
    g.text(&ut, a.fonts.text, uc, m + pad, y + pad, w - 2.0 * pad, false);
    y += th + 2.0 * pad + 8.0 * s;

    // Строки настроек.
    let mode = match st.mode.as_str() { "relay" => "Только ретрансляторы", "video" => "Только видео", _ => "Автоматически" };
    let vkline = if !a.vk_note.is_empty() && st.vk.is_none() { a.vk_note.clone() } else { st.vk.as_ref().map_or("Не выполнен. Нажмите, чтобы войти".to_string(), |x| format!("{} — нажмите, чтобы выйти", x.name)) };
    let mut rows: Vec<(String, String, u32, Action)> = vec![
        ("Режим".into(), mode.into(), TEXT, Action::Mode),
        ("Аккаунт VK".into(), vkline, TEXT, Action::Vk),
        ("Новая ссылка".into(), "Вставить из буфера обмена".into(), TEXT, Action::Paste),
    ];
    let off = offered();
    if !off.is_empty() || v.dl.is_some() || v.dl_ready.is_some() {
        let sub = match (&v.dl, &v.dl_ready) {
            (_, Some(_)) => "Скачано. Нажмите, чтобы установить".to_string(),
            (Some((d, t)), _) => if *t > 0 { format!("Скачиваем: {} %", d * 100 / t) } else { "Скачиваем…".to_string() },
            _ if !v.dl_error.is_empty() => format!("Не получилось: {}. Нажмите, чтобы повторить", v.dl_error),
            _ => format!("Сейчас {}. Нажмите, чтобы скачать", env!("CARGO_PKG_VERSION")),
        };
        rows.push((format!("Обновление до {}", if off.is_empty() { "новой версии".into() } else { off }), sub, GOOD, Action::Update));
    }
    let heights: Vec<f32> = rows.iter().map(|r| (text_height(g, &r.0, a.fonts.text, w - 2.0 * pad) + text_height(g, &r.1, a.fonts.small, w - 2.0 * pad) + 16.0 * s).max(46.0 * s)).collect();
    let total: f32 = heights.iter().sum::<f32>() + 2.0 * 6.0 * s;
    g.round(m, y, w, total, 14.0 * s, CARD, LINE);
    let mut ry = y + 6.0 * s;
    for (i, (r, hgt)) in rows.iter().zip(&heights).enumerate() {
        let hit = Hit::Row(i);
        if a.hover == hit || a.pressed == hit { g.round(m + 6.0 * s, ry, w - 12.0 * s, *hgt, 10.0 * s, if a.pressed == hit { 0x33C88BFF } else { 0x22C88BFF }, 0); }
        let t1 = g.text(&r.0, a.fonts.text, r.2, m + pad, ry + 8.0 * s, w - 2.0 * pad, false);
        g.text(&r.1, a.fonts.small, SOFT, m + pad, ry + 8.0 * s + t1, w - 2.0 * pad, false);
        a.rows.push((ry, *hgt, r.3));
        ry += hgt;
    }
    a.bottom = y + total + M * s;
    busy || (a.lit - if on { 1.0 } else { 0.0 }).abs() > 0.01
}
unsafe fn text_height(g: &G, s: &str, font: *mut GpFont, w: f32) -> f32 {
    let t: Vec<u16> = s.encode_utf16().collect();
    let r = RectF { X: 0.0, Y: 0.0, Width: w, Height: 1000.0 };
    let mut out = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
    GdipMeasureString(g.0, t.as_ptr(), t.len() as i32, font, &r, std::ptr::null(), &mut out, std::ptr::null_mut(), std::ptr::null_mut());
    out.Height
}

fn plural(n: i64, one: &str, few: &str, many: &str) -> String {
    let (a, b) = (n % 10, n % 100);
    format!("{n} {}", if a == 1 && b != 11 { one } else if (2..=4).contains(&a) && !(12..=14).contains(&b) { few } else { many })
}
fn size(b: u64) -> String { if b < 1 << 20 { format!("{} КБ", b >> 10) } else if b < 1 << 30 { format!("{:.1} МБ", b as f64 / 1048576.0) } else { format!("{:.2} ГБ", b as f64 / 1073741824.0) } }
fn date(t: i64) -> String {
    // По Москве: для срока подписки этого достаточно.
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
