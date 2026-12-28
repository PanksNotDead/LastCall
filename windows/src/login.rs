//! Вход в аккаунт VK — отдельным процессом с окном WebView2 (как в приложении для телефона).
//! Пароль вводится на странице самого VK; программа получает только веб-токен звонков.
//! `LastCall.exe --vk-login <файл>` записывает в файл {"token","uid","expires"} или {"cancel":1}.
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder};

const START: &str = "https://calls.vk.ru/";
const LOGIN: &str = "https://calls.vk.ru/call.php?act=standalone_login";
const SCRIPT: &str = "(async()=>{try{\
for(let i=0;i<120&&typeof window.vkApi?.login!=='function';i++)await new Promise(r=>setTimeout(r,250));\
for(let i=0;i<12&&!(Number(window.vk?.id)>0);i++)await new Promise(r=>setTimeout(r,250));\
if(typeof window.vkApi?.login!=='function'||!(Number(window.vk?.id)>0)){window.ipc.postMessage(JSON.stringify({login:1}));return;}\
const r=await window.vkApi.login('web_token',{},{},false);\
window.ipc.postMessage(JSON.stringify({token:r&&r.access_token||'',uid:String(window.vk.id),expires:Number(r&&r.expires)||0}));\
}catch(e){window.ipc.postMessage(JSON.stringify({error:String(e)}))}})();";

/// Папка с куками VK: удалить — значит выйти.
pub fn data_dir() -> std::path::PathBuf { crate::store::dir().join("vk-web") }

/// Только сайты VK: вход, проверка, звонки.
fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return url == "about:blank" };
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or("").to_ascii_lowercase();
    ["vk.ru", "vk.com", "vk.me", "vkuser.net", "userapi.com", "mail.ru", "ok.ru", "okcdn.ru", "mycdn.me"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}
fn is_calls_home(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://calls.vk.ru") else { return false };
    let path = rest.split(['?', '#']).next().unwrap_or("");
    path.is_empty() || path == "/" || path == "/index.php"
}

enum Ev { Loaded(String), Said(String), Open(String) }

pub fn run(out: String) -> i32 {
    let el = EventLoopBuilder::<Ev>::with_user_event().build();
    let window = WindowBuilder::new().with_title("Вход в VK — LastCall").with_inner_size(tao::dpi::LogicalSize::new(480.0, 720.0)).build(&el).expect("окно");
    let mut ctx = WebContext::new(Some(data_dir()));
    let (p1, p2, p3) = (el.create_proxy(), el.create_proxy(), el.create_proxy());
    // Для проверки: LASTCALL_LOGIN_LOG=<файл> — куда записывать адреса страниц.
    let log = std::env::var("LASTCALL_LOGIN_LOG").ok();
    let note = move |s: String| if let Some(f) = &log {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) { let _ = writeln!(f, "{s}"); }
    };
    let (n1, n2, n3) = (note.clone(), note.clone(), note);
    let web = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url(START)
        .with_navigation_handler(move |u| { let ok = allowed(&u); n1(format!("go {ok} {u}")); ok })
        // Всплывающие окна VK открываем здесь же, а не в отдельном окне.
        .with_new_window_req_handler(move |u, _| {
            n2(format!("popup {u}"));
            if allowed(&u) { p3.send_event(Ev::Open(u)).ok(); }
            wry::NewWindowResponse::Deny
        })
        .with_on_page_load_handler(move |e, u| { if matches!(e, wry::PageLoadEvent::Finished) { n3(format!("loaded {u}")); p1.send_event(Ev::Loaded(u)).ok(); } })
        .with_ipc_handler(move |r| { p2.send_event(Ev::Said(r.body().clone())).ok(); })
        .build(&window)
        .expect("WebView2: установите Microsoft Edge WebView2 Runtime");
    let mut asked = false;
    let write = move |s: &str| { std::fs::write(&out, s).ok(); };
    el.run(move |ev, _, flow| {
        *flow = ControlFlow::Wait;
        match ev {
            Event::UserEvent(Ev::Loaded(u)) if is_calls_home(&u) => { web.evaluate_script(SCRIPT).ok(); }
            Event::UserEvent(Ev::Open(u)) => { web.load_url(&u).ok(); }
            Event::UserEvent(Ev::Said(s)) => {
                let v: serde_json::Value = serde_json::from_str(&s).unwrap_or_default();
                if v.get("login").is_some() {
                    if !asked { asked = true; web.load_url(LOGIN).ok(); }
                } else if v["token"].as_str().is_some_and(|t| !t.is_empty()) {
                    write(&s);
                    *flow = ControlFlow::Exit;
                } else {
                    window.set_title(&format!("VK не выдал доступ: {}", v["error"].as_str().unwrap_or("попробуйте ещё раз")));
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => { write(r#"{"cancel":1}"#); *flow = ControlFlow::Exit; }
            _ => {}
        }
    });
}
