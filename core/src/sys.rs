//! Тонкая прослойка над libc: epoll, пробуждение цикла, TUN.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

fn cvt(r: i32) -> io::Result<i32> { if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) } }

pub struct Epoll(OwnedFd);
impl Epoll {
    pub fn new() -> io::Result<Self> { Ok(Epoll(unsafe { OwnedFd::from_raw_fd(cvt(libc::epoll_create1(libc::EPOLL_CLOEXEC))?) })) }
    pub fn add(&self, fd: RawFd, id: u64) -> io::Result<()> {
        let mut e = libc::epoll_event { events: libc::EPOLLIN as u32, u64: id };
        cvt(unsafe { libc::epoll_ctl(self.0.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut e) }).map(|_| ())
    }
    pub fn del(&self, fd: RawFd) { unsafe { libc::epoll_ctl(self.0.as_raw_fd(), libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut()); } }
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
    pub fn fd(&self) -> RawFd { self.0.as_raw_fd() }
    pub fn wake(&self) { let v = 1u64; unsafe { libc::write(self.fd(), &v as *const u64 as _, 8); } }
    pub fn clear(&self) { let mut v = 0u64; unsafe { libc::read(self.fd(), &mut v as *mut u64 as _, 8); } }
}

pub fn set_nonblock(fd: RawFd) -> io::Result<()> {
    let f = cvt(unsafe { libc::fcntl(fd, libc::F_GETFL) })?;
    cvt(unsafe { libc::fcntl(fd, libc::F_SETFL, f | libc::O_NONBLOCK) }).map(|_| ())
}
pub fn read(fd: RawFd, b: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { libc::read(fd, b.as_mut_ptr() as _, b.len()) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}
pub fn write(fd: RawFd, b: &[u8]) -> io::Result<usize> {
    let n = unsafe { libc::write(fd, b.as_ptr() as _, b.len()) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}
pub fn buffers(fd: RawFd, bytes: i32) {
    for o in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, o, &bytes as *const i32 as _, 4); }
    }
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
