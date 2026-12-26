//! Linux process connector. Verify subscription before installing a local socket
//! filter, so fork/exit/thread traffic does not wake the watcher.
use crate::observe::{decode, Event};
use std::{
    collections::BTreeSet,
    io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

pub struct Connector {
    fd: OwnedFd,
}
impl AsRawFd for Connector {
    fn as_raw_fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }
}
impl Connector {
    pub fn open() -> io::Result<Self> {
        let raw = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                11,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut addr: libc::sockaddr_nl = unsafe { mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = 1;
        if unsafe {
            libc::bind(
                raw,
                (&addr as *const libc::sockaddr_nl).cast(),
                mem::size_of_val(&addr) as _,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let this = Self { fd };
        let nonce = std::process::id().wrapping_mul(2654435761);
        this.control(1, nonce)?;
        let until = Instant::now() + Duration::from_millis(800);
        let mut buf = [0u8; 4096];
        loop {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "нет ACK proc connector",
                ));
            }
            let mut p = libc::pollfd {
                fd: raw,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut p, 1, remaining.as_millis().max(1) as i32) };
            if rc < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            if rc == 0 {
                continue;
            }
            match this.recv(&mut buf) {
                Ok(n) if n >= 36 => {
                    let ack = u32::from_ne_bytes(buf[28..32].try_into().unwrap());
                    if ack == nonce.wrapping_add(1) {
                        if let Ok(Some(Event::Ack(err))) = decode(&buf[..n]) {
                            if err != 0 {
                                return Err(io::Error::from_raw_os_error(err));
                            }
                            break;
                        }
                    }
                }
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e),
            }
        }
        this.filter_exec()?;
        Ok(this)
    }
    fn control(&self, op: u32, nonce: u32) -> io::Result<()> {
        // nlmsghdr + cn_msg + legacy proc_cn_mcast_op (works on older kernels).
        let mut b = Vec::with_capacity(40);
        b.extend_from_slice(&40u32.to_ne_bytes());
        b.extend_from_slice(&3u16.to_ne_bytes());
        b.extend_from_slice(&0u16.to_ne_bytes());
        b.extend_from_slice(&nonce.to_ne_bytes());
        b.extend_from_slice(&std::process::id().to_ne_bytes());
        for v in [1u32, 1, nonce, nonce] {
            b.extend_from_slice(&v.to_ne_bytes());
        }
        b.extend_from_slice(&4u16.to_ne_bytes());
        b.extend_from_slice(&0u16.to_ne_bytes());
        b.extend_from_slice(&op.to_ne_bytes());
        let mut dst: libc::sockaddr_nl = unsafe { mem::zeroed() };
        dst.nl_family = libc::AF_NETLINK as u16;
        let n = unsafe {
            libc::sendto(
                self.as_raw_fd(),
                b.as_ptr().cast(),
                b.len(),
                0,
                (&dst as *const libc::sockaddr_nl).cast(),
                mem::size_of_val(&dst) as _,
            )
        };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else if n as usize != b.len() {
            Err(io::ErrorKind::WriteZero.into())
        } else {
            Ok(())
        }
    }
    fn filter_exec(&self) -> io::Result<()> {
        // Classic BPF: load proc_event.what at byte 36, accept EXEC only when
        // process_pid == process_tgid. Socket filtering also works on older kernels.
        let ins = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
        let mut code = [
            ins(0x20, 0, 0, 36),
            ins(0x15, 0, 5, u32::from_be_bytes(2u32.to_ne_bytes())),
            ins(0x20, 0, 0, 52),
            ins(0x07, 0, 0, 0),
            ins(0x20, 0, 0, 56),
            ins(0x1d, 0, 1, 0),
            ins(0x06, 0, 0, u32::MAX),
            ins(0x06, 0, 0, 0),
        ];
        let prog = libc::sock_fprog {
            len: code.len() as u16,
            filter: code.as_mut_ptr(),
        };
        let rc = unsafe {
            libc::setsockopt(
                self.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_ATTACH_FILTER,
                (&prog as *const libc::sock_fprog).cast(),
                mem::size_of_val(&prog) as _,
            )
        };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut from: libc::sockaddr_nl = unsafe { mem::zeroed() };
        let mut len = mem::size_of_val(&from) as libc::socklen_t;
        let n = unsafe {
            libc::recvfrom(
                self.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_TRUNC,
                (&mut from as *mut libc::sockaddr_nl).cast(),
                &mut len,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if from.nl_pid != 0 || n as usize > buf.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(n as usize)
    }
    pub fn drain(&self) -> (BTreeSet<u32>, bool) {
        let mut pids = BTreeSet::new();
        let mut lost = false;
        let mut buf = [0u8; 4096];
        for _ in 0..256 {
            match self.recv(&mut buf) {
                Ok(n) => match decode(&buf[..n]) {
                    Ok(Some(Event::Exec(pid))) => {
                        pids.insert(pid);
                    }
                    Ok(_) => (),
                    Err(_) => lost = true,
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    lost = true;
                    break;
                }
            }
        }
        (pids, lost)
    }
}
impl Drop for Connector {
    fn drop(&mut self) {
        let _ = self.control(2, 0);
    }
}
