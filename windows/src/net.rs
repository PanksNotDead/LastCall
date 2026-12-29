//! Интерфейс VPN на Windows: адаптер Wintun, кольца которого ядро читает и пишет напрямую, и маршруты.
//! Весь IPv4 уходит в туннель двумя половинами (0/1 и 128/1), а сокеты к VK привязаны
//! к обычному интерфейсу (IP_UNICAST_IF), поэтому связь не замыкается сама на себя.
use lastcall_core::sys::{self, Device, Fd, Raw, Tun};
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wintun::{Adapter, Packet, Session, Wintun};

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
        // Маршруты могли остаться после аварийного выхода — убираем.
        let mut n = Net { _wintun: w, adapter, session: None, ip: String::new(), routed: true };
        n.unroute();
        Ok(n)
    }

    /// Поднимает интерфейс с адресом от сервера. Возвращает интерфейс для ядра,
    /// или None, если он уже был с этим адресом (переподключение без разрыва соединений).
    pub fn up(&mut self, ip: &str) -> Result<Option<Tun>, String> {
        if self.session.is_some() && self.ip == ip { return Ok(None); }
        self.close();
        let addr: Ipv4Addr = ip.parse().map_err(|_| "сервер дал непонятный адрес".to_string())?;
        set_address(self.index(), addr)?;
        self.adapter.set_mtu(lastcall_core::wire::MTU).ok();
        self.adapter.set_dns_servers(&[IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))]).ok();
        let session = Arc::new(self.adapter.start_session(wintun::MAX_RING_CAPACITY).map_err(|e| format!("сеанс Wintun: {e}"))?);
        let stop = Arc::new(AtomicBool::new(false));
        let dev = Arc::new(Ring::new(session.clone())?);
        // Поток ждёт пакеты от системы и складывает их в очередь; копирования через сокеты нет.
        {
            let (s, d, stop) = (session.clone(), dev.clone(), stop.clone());
            std::thread::Builder::new().name("wintun".into()).spawn(move || {
                while !stop.load(Ordering::Relaxed) { match s.receive_blocking() { Ok(p) => d.push(p), Err(_) => break } }
            }).map_err(|e| e.to_string())?;
        }
        self.session = Some((session, stop));
        self.ip = ip.into();
        Ok(Some(dev))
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
        // IPv6 тоже в туннель (сервер его не возит): иначе браузер идёт к сайту по IPv6 мимо VPN,
        // упирается в защиту от утечек и показывает ошибку. Адреса IPv6 у туннеля нет, поэтому
        // Windows сама выбирает IPv4, а IPv6 к интернету просто недоступен.
        for dst in ["::/1", "8000::/1"] {
            crate::store::quiet("netsh", &["interface", "ipv6", "delete", "route", dst, &format!("interface={i}"), "store=active"]);
            crate::store::quiet("netsh", &["interface", "ipv6", "add", "route", dst, &format!("interface={i}"), "metric=3", "store=active"]);
        }
        crate::store::quiet("ipconfig", &["/flushdns"]);
        self.routed = true;
        Ok(())
    }
    /// Пока связи нет, интернет идёт как обычно: иначе не до чего было бы достучаться, чтобы переподключиться.
    pub fn unroute(&mut self) {
        if !self.routed { return; }
        for (dst, mask) in [("0.0.0.0", "128.0.0.0"), ("128.0.0.0", "128.0.0.0")] { crate::store::quiet("route", &["delete", dst, "mask", mask, GATEWAY]); }
        let i = self.index().to_string();
        for dst in ["::/1", "8000::/1"] { crate::store::quiet("netsh", &["interface", "ipv6", "delete", "route", dst, &format!("interface={i}"), "store=active"]); }
        self.routed = false;
    }
    pub fn index(&self) -> u32 { self.adapter.get_adapter_index().unwrap_or(0) }
    /// LUID адаптера — для фильтров защиты от утечек.
    pub fn luid(&self) -> u64 { unsafe { self.adapter.get_luid().Value } }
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

/// Кольца Wintun как интерфейс для ядра. Пришедшие пакеты лежат в очереди как есть (в памяти Wintun);
/// цикл обмена будит байт в сокет, только когда очередь из пустой стала непустой.
struct Ring { session: Arc<Session>, queue: Mutex<VecDeque<Packet>>, tx: UdpSocket, rx: UdpSocket }
impl Ring {
    fn new(session: Arc<Session>) -> Result<Ring, String> {
        let rx = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let tx = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        tx.connect(rx.local_addr().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        rx.set_nonblocking(true).ok();
        tx.set_nonblocking(true).ok();
        Ok(Ring { session, queue: Mutex::new(VecDeque::with_capacity(1024)), tx, rx })
    }
    fn push(&self, p: Packet) {
        let mut q = self.queue.lock().unwrap();
        // Ядро не успевает — старое выбрасываем, как переполненный сетевой буфер.
        if q.len() >= 4096 { q.pop_front(); }
        q.push_back(p);
        if q.len() == 1 { self.tx.send(&[1]).ok(); }
    }
}
impl Device for Ring {
    fn recv(&self, b: &mut [u8]) -> io::Result<usize> {
        let mut q = self.queue.lock().unwrap();
        match q.pop_front() {
            Some(p) => { let d = p.bytes(); let n = d.len().min(b.len()); b[..n].copy_from_slice(&d[..n]); Ok(n) }
            None => { let mut x = [0u8; 64]; while self.rx.recv(&mut x).is_ok() {} Err(io::ErrorKind::WouldBlock.into()) }
        }
    }
    fn send(&self, b: &[u8]) -> io::Result<usize> {
        let mut p = self.session.allocate_send_packet(b.len() as u16).map_err(|e| io::Error::other(e.to_string()))?;
        p.bytes_mut().copy_from_slice(b);
        self.session.send_packet(p);
        Ok(b.len())
    }
    fn fd(&self) -> Fd { self.rx.raw() }
}
