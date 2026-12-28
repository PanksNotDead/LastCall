//! Интерфейс VPN на Windows: адаптер Wintun, мост к ядру через трубу на 127.0.0.1 и маршруты.
//! Весь IPv4 уходит в туннель двумя половинами (0/1 и 128/1), а сокеты к VK привязаны
//! к обычному интерфейсу (IP_UNICAST_IF), поэтому связь не замыкается сама на себя.
use lastcall_core::sys::{self, Pipe};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use wintun::{Adapter, Session, Wintun};

static DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wintun.dll"));
const GATEWAY: &str = "10.77.0.1";

pub struct Net {
    _wintun: Wintun,
    adapter: Arc<Adapter>,
    session: Option<(Arc<Session>, Arc<AtomicBool>)>,
    ip: String,
    routed: bool,
}

fn load() -> Result<Wintun, String> {
    if DLL.is_empty() { return Err("в сборке нет wintun.dll".into()); }
    let path = crate::store::dir().join("wintun.dll");
    if std::fs::read(&path).map(|b| b != DLL).unwrap_or(true) { std::fs::write(&path, DLL).map_err(|e| format!("не удалось записать wintun.dll: {e}"))?; }
    unsafe { wintun::load_from_path(&path) }.map_err(|e| format!("Wintun не загрузился: {e}"))
}

impl Net {
    pub fn new() -> Result<Net, String> {
        let w = load()?;
        let adapter = match Adapter::open(&w, "LastCall") { Ok(a) => a, Err(_) => Adapter::create(&w, "LastCall", "LastCall", None).map_err(|e| format!("не удалось создать сетевой адаптер: {e}"))? };
        Ok(Net { _wintun: w, adapter, session: None, ip: String::new(), routed: false })
    }

    /// Поднимает интерфейс с адресом от сервера. Возвращает конец трубы для ядра,
    /// или None, если интерфейс уже был с этим адресом (переподключение без разрыва соединений).
    pub fn up(&mut self, ip: &str) -> Result<Option<Pipe>, String> {
        if self.session.is_some() && self.ip == ip { return Ok(None); }
        self.close();
        let addr: Ipv4Addr = ip.parse().map_err(|_| "сервер дал непонятный адрес".to_string())?;
        set_address(self.index(), addr)?;
        self.adapter.set_mtu(lastcall_core::wire::MTU).ok();
        self.adapter.set_dns_servers(&[IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))]).ok();
        let session = Arc::new(self.adapter.start_session(wintun::MAX_RING_CAPACITY).map_err(|e| format!("сеанс Wintun: {e}"))?);
        let (ours, theirs) = Pipe::pair().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let bridge = Arc::new(theirs);
        // Из системы в ядро.
        {
            let (s, b, stop) = (session.clone(), bridge.clone(), stop.clone());
            std::thread::Builder::new().name("wintun-in".into()).spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match s.receive_blocking() { Ok(p) => { b.send(p.bytes()).ok(); } Err(_) => break }
                }
            }).map_err(|e| e.to_string())?;
        }
        // Из ядра в систему.
        {
            let (s, b, stop) = (session.clone(), bridge.clone(), stop.clone());
            b.set_read_timeout(Some(std::time::Duration::from_millis(500))).ok();
            std::thread::Builder::new().name("wintun-out".into()).spawn(move || {
                let mut buf = vec![0u8; 65536];
                while !stop.load(Ordering::Relaxed) {
                    let Ok(n) = b.recv(&mut buf) else { continue };
                    if n == 0 { continue; }
                    if let Ok(mut p) = s.allocate_send_packet(n as u16) { p.bytes_mut().copy_from_slice(&buf[..n]); s.send_packet(p); }
                }
            }).map_err(|e| e.to_string())?;
        }
        self.session = Some((session, stop));
        self.ip = ip.into();
        Ok(Some(ours))
    }

    /// Весь интернет — в туннель.
    pub fn route(&mut self) -> Result<(), String> {
        if self.routed { return Ok(()); }
        keep_bypass(self.index());
        let i = self.index().to_string();
        for (dst, mask) in [("0.0.0.0", "128.0.0.0"), ("128.0.0.0", "128.0.0.0")] {
            crate::store::quiet("route", &["delete", dst, "mask", mask, GATEWAY]);
            if crate::store::quiet("route", &["add", dst, "mask", mask, GATEWAY, "metric", "3", "if", &i]).is_none() { self.unroute(); return Err("система не дала изменить маршруты".into()); }
        }
        self.routed = true;
        Ok(())
    }
    /// Пока связи нет, интернет идёт как обычно: иначе не до чего было бы достучаться, чтобы переподключиться.
    pub fn unroute(&mut self) {
        for (dst, mask) in [("0.0.0.0", "128.0.0.0"), ("128.0.0.0", "128.0.0.0")] { crate::store::quiet("route", &["delete", dst, "mask", mask, GATEWAY]); }
        self.routed = false;
    }
    pub fn index(&self) -> u32 { self.adapter.get_adapter_index().unwrap_or(0) }
    pub fn close(&mut self) {
        self.unroute();
        if let Some((s, stop)) = self.session.take() { stop.store(true, Ordering::Relaxed); s.shutdown().ok(); }
        self.ip.clear();
    }
}
impl Drop for Net { fn drop(&mut self) { self.close(); } }

/// Обычный интерфейс с выходом в интернет: маршрут по умолчанию с наименьшей метрикой, не наш адаптер.
pub fn physical(not: u32) -> u32 {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetIpForwardTable, MIB_IPFORWARDROW, MIB_IPFORWARDTABLE};
    let mut size = 0u32;
    unsafe { GetIpForwardTable(std::ptr::null_mut(), &mut size, 0) };
    if size == 0 { return 0; }
    let mut buf = vec![0u8; size as usize + 64];
    let t = buf.as_mut_ptr() as *mut MIB_IPFORWARDTABLE;
    if unsafe { GetIpForwardTable(t, &mut size, 0) } != 0 { return 0; }
    let n = unsafe { (*t).dwNumEntries } as usize;
    let rows = unsafe { std::slice::from_raw_parts((*t).table.as_ptr() as *const MIB_IPFORWARDROW, n) };
    rows.iter().filter(|r| r.dwForwardDest == 0 && r.dwForwardMask == 0 && r.dwForwardIfIndex != not).min_by_key(|r| r.dwForwardMetric1).map_or(0, |r| r.dwForwardIfIndex)
}
/// Новые сокеты к VK пойдут через обычный интерфейс.
pub fn keep_bypass(tunnel: u32) { sys::BYPASS_IF.store(physical(tunnel), Ordering::Relaxed); }

/// Адрес интерфейса сразу «готовым»: без проверки на дубликат, которую netsh ждёт несколько секунд.
fn set_address(index: u32, ip: Ipv4Addr) -> Result<(), String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, IpDadStatePreferred};
    unsafe {
        // Старые адреса этого интерфейса убираем: сервер мог дать другой.
        let mut t: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
        if GetUnicastIpAddressTable(AF_INET, &mut t) == 0 && !t.is_null() {
            let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
            for r in rows.iter().filter(|r| r.InterfaceIndex == index) { DeleteUnicastIpAddressEntry(r); }
            FreeMibTable(t as _);
        }
        let mut row: MIB_UNICASTIPADDRESS_ROW = std::mem::zeroed();
        InitializeUnicastIpAddressEntry(&mut row);
        row.InterfaceIndex = index;
        row.Address.Ipv4.sin_family = AF_INET;
        row.Address.Ipv4.sin_addr.S_un.S_addr = u32::from(ip).to_be();
        row.OnLinkPrefixLength = 16;
        row.DadState = IpDadStatePreferred;
        let r = CreateUnicastIpAddressEntry(&row);
        if r != 0 && r != 5010 { return Err(format!("адрес интерфейса: ошибка {r}")); }
    }
    Ok(())
}
