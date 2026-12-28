//! Мост к Android: класс `app.lastcall.client.Core`.
use crate::{Client, Config};
use jni::sys::jboolean;
use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::JNIEnv;
use std::os::fd::FromRawFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;

static CLIENT: Mutex<Option<Arc<Client>>> = Mutex::new(None);
fn current() -> Option<Arc<Client>> { CLIENT.lock().ok()?.clone() }
fn text(e: &mut JNIEnv, s: &JString) -> String { e.get_string(s).map(|s| s.into()).unwrap_or_default() }
fn give(e: &mut JNIEnv, s: Option<String>) -> jstring { s.and_then(|s| e.new_string(s).ok()).map_or(std::ptr::null_mut(), |s| s.into_raw()) }

/// Новый закрытый ключ устройства, hex.
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_newKey(mut e: JNIEnv, _: JClass) -> jstring { let k = lastcall_core::hex(&lastcall_core::noise::keypair().0); give(&mut e, Some(k)) }
/// null — ссылка верная, иначе текст ошибки.
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_checkLink(mut e: JNIEnv, _: JClass, s: JString) -> jstring { let s = text(&mut e, &s); give(&mut e, lastcall_core::link::Access::decode(&s).err()) }
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_start(mut e: JNIEnv, _: JClass, s: JString) -> jstring {
    let s = text(&mut e, &s);
    let r = serde_json::from_str::<Config>(&s).map_err(|e| e.to_string()).and_then(Client::start);
    let err = match r { Ok(c) => { if let Some(o) = CLIENT.lock().unwrap().replace(Arc::new(c)) { o.stop(); } None } Err(e) => Some(e) };
    give(&mut e, err)
}
/// Следующее состояние в JSON или null, если за `ms` ничего не изменилось.
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_next(mut e: JNIEnv, _: JClass, ms: jint) -> jstring {
    let s = current().and_then(|c| c.next(Duration::from_millis(ms.max(0) as u64)));
    give(&mut e, s.and_then(|s| serde_json::to_string(&s).ok()))
}
/// Передаёт дескриптор VPN-интерфейса; закрывает его ядро.
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_setTun(_: JNIEnv, _: JClass, fd: jint) { let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }; if let Some(c) = current() { c.set_tun(fd); } }
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_networkChanged(_: JNIEnv, _: JClass) { if let Some(c) = current() { c.network_changed(); } }
/// Скачать обновление через туннель; ход виден в состояниях download/downloaded/downloadfailed.
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_download(mut e: JNIEnv, _: JClass, kind: JString, path: JString) -> jboolean {
    let (k, p) = (text(&mut e, &kind), text(&mut e, &path));
    match current() { Some(c) => { c.download(&k, &p); 1 } None => 0 }
}
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_stop(_: JNIEnv, _: JClass) { if let Some(c) = CLIENT.lock().unwrap().take() { c.stop(); } }
/// Проверяет вход в VK и открывает сеанс звонков. Ответ: {"ok": аккаунт} или {"error": текст}. Долгий: вызывать не из главного потока.
#[no_mangle]
pub extern "system" fn Java_app_lastcall_client_Core_vkLogin(mut e: JNIEnv, _: JClass, token: JString, uid: jni::sys::jlong, expires: jni::sys::jlong) -> jstring {
    let t = text(&mut e, &token);
    let r = match lastcall_core::vk::Account::login(&t, uid, expires) { Ok(a) => serde_json::json!({"ok": a}), Err(x) => serde_json::json!({"error": x.to_string()}) };
    give(&mut e, Some(r.to_string()))
}
