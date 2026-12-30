//! Тонкая прослойка над системой: ожидание событий, пробуждение цикла, TUN, локальная «труба».
//! Linux и Android — epoll и libc; Windows — WSAPoll над сокетами: там и TUN, и труба,
//! и будильник сделаны сокетами на 127.0.0.1, чтобы цикл ждал всё одним вызовом.
use std::io;
use std::net::{TcpStream, UdpSocket};

#[cfg(unix)] pub type Fd = std::os::fd::RawFd;
#[cfg(windows)] pub type Fd = std::os::windows::io::RawSocket;

/// Номер, по которому система ждёт событий.
pub trait Raw { fn raw(&self) -> Fd; }
#[cfg(unix)] mod raw_impl {
    use super::*;
    use std::os::fd::AsRawFd;
    impl Raw for UdpSocket { fn raw(&self) -> Fd { self.as_raw_fd() } }
    impl Raw for TcpStream { fn raw(&self) -> Fd { self.as_raw_fd() } }
    impl Raw for std::os::fd::OwnedFd { fn raw(&self) -> Fd { self.as_raw_fd() } }
}
#[cfg(windows)] mod raw_impl {
    use super::*;
    use std::os::windows::io::AsRawSocket;
    impl Raw for UdpSocket { fn raw(&self) -> Fd { self.as_raw_socket() } }
    impl Raw for TcpStream { fn raw(&self) -> Fd { self.as_raw_socket() } }
}

/// Двусторонняя труба для пакетов внутри процесса (видеосвязь ↔ цикл обмена).
#[cfg(unix)]
pub struct Pipe(std::os::unix::net::UnixDatagram);
#[cfg(windows)]
pub struct Pipe(UdpSocket);
impl Pipe {
    #[cfg(unix)]
    pub fn pair() -> io::Result<(Pipe, Pipe)> { let (a, b) = std::os::unix::net::UnixDatagram::pair()?; Ok((Pipe(a), Pipe(b))) }
    #[cfg(windows)]
    pub fn pair() -> io::Result<(Pipe, Pipe)> {
        let a = UdpSocket::bind("127.0.0.1:0")?;
        let b = UdpSocket::bind("127.0.0.1:0")?;
        a.connect(b.local_addr()?)?;
        b.connect(a.local_addr()?)?;
        Ok((Pipe(a), Pipe(b)))
    }
    pub fn send(&self, b: &[u8]) -> io::Result<usize> { self.0.send(b) }
    pub fn recv(&self, b: &mut [u8]) -> io::Result<usize> { self.0.recv(b) }
    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> { self.0.set_nonblocking(on) }
    pub fn set_read_timeout(&self, t: Option<std::time::Duration>) -> io::Result<()> { self.0.set_read_timeout(t) }
}
#[cfg(unix)] impl Raw for Pipe { fn raw(&self) -> Fd { use std::os::fd::AsRawFd; self.0.as_raw_fd() } }
#[cfg(windows)] impl Raw for Pipe { fn raw(&self) -> Fd { use std::os::windows::io::AsRawSocket; self.0.as_raw_socket() } }

/// Интерфейс VPN: на Linux и Android — дескриптор TUN.
#[cfg(unix)] pub type Tun = std::os::fd::OwnedFd;
#[cfg(unix)] pub type TunRef = Fd;
#[cfg(unix)] pub fn tun_ref(t: &Tun) -> TunRef { t.raw() }
#[cfg(unix)] pub fn tun_read(t: &TunRef, b: &mut [u8]) -> io::Result<usize> { read(*t, b) }
#[cfg(unix)] pub fn tun_write(t: &TunRef, b: &[u8]) -> io::Result<usize> { write(*t, b) }

/// На Windows интерфейс — кольца Wintun в памяти: пакеты читаются и пишутся без системных вызовов,
/// а цикл обмена будит сокет-звонок, только когда очередь из пустой стала непустой.
#[cfg(windows)]
pub trait Device: Send + Sync {
    /// Следующий пакет или WouldBlock.
    fn recv(&self, b: &mut [u8]) -> io::Result<usize>;
    fn send(&self, b: &[u8]) -> io::Result<usize>;
    /// Сокет, который становится читаемым, когда пришли пакеты.
    fn fd(&self) -> Fd;
}
#[cfg(windows)] pub type Tun = std::sync::Arc<dyn Device>;
#[cfg(windows)] pub type TunRef = Tun;
#[cfg(windows)] impl Raw for Tun { fn raw(&self) -> Fd { self.fd() } }
#[cfg(windows)] pub fn tun_ref(t: &Tun) -> TunRef { t.clone() }
#[cfg(windows)] pub fn tun_read(t: &TunRef, b: &mut [u8]) -> io::Result<usize> { t.recv(b) }
#[cfg(windows)] pub fn tun_write(t: &TunRef, b: &[u8]) -> io::Result<usize> { t.send(b) }

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    fn cvt(r: i32) -> io::Result<i32> { if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) } }

    pub struct Epoll(OwnedFd);
    impl Epoll {
        pub fn new() -> io::Result<Self> { Ok(Epoll(unsafe { OwnedFd::from_raw_fd(cvt(libc::epoll_create1(libc::EPOLL_CLOEXEC))?) })) }
        pub fn add(&self, fd: Fd, id: u64) -> io::Result<()> {
            let mut e = libc::epoll_event { events: libc::EPOLLIN as u32, u64: id };
            cvt(unsafe { libc::epoll_ctl(self.0.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut e) }).map(|_| ())
        }
        pub fn del(&self, fd: Fd) { unsafe { libc::epoll_ctl(self.0.as_raw_fd(), libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut()); } }
        pub fn wait(&self, ids: &mut Vec<u64>, ms: i32) {
            let mut ev = [libc::epoll_event { events: 0, u64: 0 }; 128];
            let n = unsafe { libc::epoll_wait(self.0.as_raw_fd(), ev.as_mut_ptr(), 128, ms) };
            ids.clear();
            ids.extend(ev.iter().take(n.max(0) as usize).map(|e| e.u64));
        }
    }

    /// Будит цикл из другого потока.
    pub struct Waker(OwnedFd);
    impl Waker {
        pub fn new() -> io::Result<Self> { Ok(Waker(unsafe { OwnedFd::from_raw_fd(cvt(libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK))?) })) }
        pub fn fd(&self) -> Fd { self.0.as_raw_fd() }
        pub fn wake(&self) { let v = 1u64; unsafe { libc::write(self.fd(), &v as *const u64 as _, 8); } }
        pub fn clear(&self) { let mut v = 0u64; unsafe { libc::read(self.fd(), &mut v as *mut u64 as _, 8); } }
    }

    pub fn set_nonblock(fd: Fd) -> io::Result<()> {
        let f = cvt(unsafe { libc::fcntl(fd, libc::F_GETFL) })?;
        cvt(unsafe { libc::fcntl(fd, libc::F_SETFL, f | libc::O_NONBLOCK) }).map(|_| ())
    }
    pub fn read(fd: Fd, b: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { libc::read(fd, b.as_mut_ptr() as _, b.len()) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
    }
    pub fn write(fd: Fd, b: &[u8]) -> io::Result<usize> {
        let n = unsafe { libc::write(fd, b.as_ptr() as _, b.len()) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
    }
    pub fn buffers(fd: Fd, bytes: i32) {
        for o in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
            unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, o, &bytes as *const i32 as _, 4); }
        }
    }
    /// Ждёт готовности: (номер, ждать ли и записи).
    pub fn poll(fds: &[(Fd, bool)], ms: i32) {
        let mut p: Vec<libc::pollfd> = fds.iter().map(|(fd, w)| libc::pollfd { fd: *fd, events: libc::POLLIN | if *w { libc::POLLOUT } else { 0 }, revents: 0 }).collect();
        unsafe { libc::poll(p.as_mut_ptr(), p.len() as _, ms) };
    }

    /// Открывает TUN-интерфейс (Linux, нужны права root).
    #[cfg(target_os = "linux")]
    pub fn open_tun(name: &str) -> io::Result<OwnedFd> {
        let fd = unsafe { OwnedFd::from_raw_fd(cvt(libc::open(c"/dev/net/tun".as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC))?) };
        #[repr(C)]
        struct Ifreq { name: [u8; 16], flags: i16, pad: [u8; 22] }
        let mut r = Ifreq { name: [0; 16], flags: 0x0001 | 0x1000, pad: [0; 22] };
        let n = name.len().min(15);
        r.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        cvt(unsafe { libc::ioctl(fd.as_raw_fd(), 0x4004_54ca as _, &r) })?;
        Ok(fd)
    }
    /// Сокет уходит в сеть мимо VPN — нужно только на Windows: на Android приложение и так вне туннеля.
    pub fn bypass(_s: &UdpSocket) {}
    pub fn tcp(a: &std::net::SocketAddr, t: std::time::Duration) -> io::Result<std::net::TcpStream> { std::net::TcpStream::connect_timeout(a, t) }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use windows_sys::Win32::Networking::WinSock as ws;

    pub struct Epoll(RefCell<Vec<(Fd, u64)>>);
    impl Epoll {
        pub fn new() -> io::Result<Self> { Ok(Epoll(RefCell::new(vec![]))) }
        pub fn add(&self, fd: Fd, id: u64) -> io::Result<()> { self.0.borrow_mut().push((fd, id)); Ok(()) }
        pub fn del(&self, fd: Fd) { self.0.borrow_mut().retain(|x| x.0 != fd); }
        pub fn wait(&self, ids: &mut Vec<u64>, ms: i32) {
            ids.clear();
            let list = self.0.borrow().clone();
            if list.is_empty() { std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64)); return; }
            let mut p: Vec<ws::WSAPOLLFD> = list.iter().map(|(fd, _)| ws::WSAPOLLFD { fd: *fd as usize, events: ws::POLLRDNORM as i16, revents: 0 }).collect();
            let n = unsafe { ws::WSAPoll(p.as_mut_ptr(), p.len() as u32, ms) };
            if n <= 0 { return; }
            for (x, (_, id)) in p.iter().zip(list) { if x.revents != 0 { ids.push(id); } }
        }
    }

    /// Будит цикл из другого потока: байт в сокет на 127.0.0.1.
    pub struct Waker { tx: UdpSocket, rx: UdpSocket }
    impl Waker {
        pub fn new() -> io::Result<Self> {
            let rx = UdpSocket::bind("127.0.0.1:0")?;
            let tx = UdpSocket::bind("127.0.0.1:0")?;
            tx.connect(rx.local_addr()?)?;
            rx.set_nonblocking(true)?;
            tx.set_nonblocking(true)?;
            Ok(Waker { tx, rx })
        }
        pub fn fd(&self) -> Fd { self.rx.raw() }
        pub fn wake(&self) { self.tx.send(&[1]).ok(); }
        pub fn clear(&self) { let mut b = [0u8; 64]; while self.rx.recv(&mut b).is_ok() {} }
    }

    pub fn set_nonblock(fd: Fd) -> io::Result<()> {
        let mut on: u32 = 1;
        if unsafe { ws::ioctlsocket(fd as usize, ws::FIONBIO, &mut on) } != 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }
    pub fn read(fd: Fd, b: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { ws::recv(fd as usize, b.as_mut_ptr(), b.len() as i32, 0) };
        if n < 0 { Err(last()) } else { Ok(n as usize) }
    }
    pub fn write(fd: Fd, b: &[u8]) -> io::Result<usize> {
        let n = unsafe { ws::send(fd as usize, b.as_ptr(), b.len() as i32, 0) };
        if n < 0 { Err(last()) } else { Ok(n as usize) }
    }
    fn last() -> io::Error {
        let e = unsafe { ws::WSAGetLastError() };
        if e == ws::WSAEWOULDBLOCK { io::ErrorKind::WouldBlock.into() } else { io::Error::from_raw_os_error(e) }
    }
    pub fn buffers(fd: Fd, bytes: i32) {
        for o in [ws::SO_RCVBUF, ws::SO_SNDBUF] {
            unsafe { ws::setsockopt(fd as usize, ws::SOL_SOCKET, o, &bytes as *const i32 as _, 4); }
        }
    }
    pub fn poll(fds: &[(Fd, bool)], ms: i32) {
        let mut p: Vec<ws::WSAPOLLFD> = fds.iter().map(|(fd, w)| ws::WSAPOLLFD { fd: *fd as usize, events: (ws::POLLRDNORM | if *w { ws::POLLWRNORM } else { 0 }) as i16, revents: 0 }).collect();
        unsafe { ws::WSAPoll(p.as_mut_ptr(), p.len() as u32, ms) };
    }

    /// Номер сетевого интерфейса, через который сокеты должны идти мимо VPN (0 — не задан).
    pub static BYPASS_IF: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    /// Сокет к VK уходит через обычную сеть, а не в туннель: иначе связь сама себя закольцует.
    pub fn bypass(s: &UdpSocket) {
        // Windows по ответу ICMP «порт недоступен» роняет следующий приём с WSAECONNRESET —
        // для связи через UDP это не ошибка, отключаем.
        let (mut off, mut got) = (0u32, 0u32);
        unsafe { ws::WSAIoctl(s.raw() as usize, 0x9800_000C /* SIO_UDP_CONNRESET */, &mut off as *mut u32 as _, 4, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut(), None); }
        let i = BYPASS_IF.load(std::sync::atomic::Ordering::Relaxed);
        if i == 0 { return; }
        // IP_UNICAST_IF ждёт номер интерфейса в сетевом порядке байт.
        let v = i.to_be();
        unsafe { ws::setsockopt(s.raw() as usize, ws::IPPROTO_IP, ws::IP_UNICAST_IF, &v as *const u32 as _, 4); }
    }

    /// Соединение TCP к VK (сигнальный канал звонка) мимо VPN. Без этого после включения маршрутов
    /// уже открытый канал уходит в туннель с чужим адресом отправителя и через ~20 с рвётся.
    pub fn tcp(a: &std::net::SocketAddr, t: std::time::Duration) -> io::Result<std::net::TcpStream> {
        use std::os::windows::io::FromRawSocket;
        let i = BYPASS_IF.load(std::sync::atomic::Ordering::Relaxed);
        let std::net::SocketAddr::V4(v4) = a else { return std::net::TcpStream::connect_timeout(a, t) };
        if i == 0 { return std::net::TcpStream::connect_timeout(a, t); }
        // Сокеты Windows готовит стандартная библиотека при первом сокете (WSAStartup) — делаем это заранее.
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| { let _ = UdpSocket::bind("127.0.0.1:0"); });
        unsafe {
            let s = ws::socket(ws::AF_INET as _, ws::SOCK_STREAM as _, ws::IPPROTO_TCP as _);
            if s == ws::INVALID_SOCKET { return Err(io::Error::last_os_error()); }
            let stream = std::net::TcpStream::from_raw_socket(s as _);
            let v = i.to_be();
            ws::setsockopt(s, ws::IPPROTO_IP as _, ws::IP_UNICAST_IF as _, &v as *const u32 as _, 4);
            stream.set_nonblocking(true)?;
            let mut sa: ws::SOCKADDR_IN = std::mem::zeroed();
            sa.sin_family = ws::AF_INET as _;
            sa.sin_port = v4.port().to_be();
            sa.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.ip().octets());
            if ws::connect(s, &sa as *const ws::SOCKADDR_IN as *const ws::SOCKADDR, std::mem::size_of::<ws::SOCKADDR_IN>() as i32) != 0 {
                let e = ws::WSAGetLastError();
                if e != ws::WSAEWOULDBLOCK { return Err(io::Error::from_raw_os_error(e as i32)); }
            }
            let mut p = [ws::WSAPOLLFD { fd: s, events: ws::POLLWRNORM as _, revents: 0 }];
            if ws::WSAPoll(p.as_mut_ptr(), 1, t.as_millis().min(60_000) as i32) <= 0 { return Err(io::Error::new(io::ErrorKind::TimedOut, "нет ответа")); }
            if let Some(e) = stream.take_error()? { return Err(e); }
            if p[0].revents as i32 & (ws::POLLERR as i32 | ws::POLLHUP as i32) != 0 { return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "соединение отвергнуто")); }
            stream.set_nonblocking(false)?;
            Ok(stream)
        }
    }
}
pub use imp::*;
