//! Test support: addresses whose state a test owns.
//!
//! "A port nobody listens on" is NOT the port of a listener bound and
//! dropped: once freed, the OS hands that port to the next socket that asks
//! for one — a test running beside this one, any process of a loaded host —
//! and the dead address answers. A dead port is a socket that is bound and
//! never listens: the port stays reserved for as long as the test holds the
//! socket, and every connect to it is refused.

use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// A loopback port that refuses connections for as long as this lives.
pub(crate) struct DeadPort {
    _held: OwnedFd,
    pub addr: SocketAddr,
}

impl std::fmt::Display for DeadPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.addr.fmt(f)
    }
}

/// A loopback socket bound to `port` (0: one the OS chooses) that does not
/// listen. `shared`: SO_REUSEPORT, so a second socket of this process can
/// bind the same port.
fn bound(port: u16, shared: bool) -> (OwnedFd, SocketAddr) {
    // SAFETY: plain socket calls on a descriptor this function owns; the
    // sockaddr_in is zeroed and filled before use.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
        let held = OwnedFd::from_raw_fd(fd);
        if shared {
            let on: libc::c_int = 1;
            let rc = libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_REUSEPORT, &on as *const _ as *const libc::c_void, std::mem::size_of::<libc::c_int>() as libc::socklen_t);
            assert_eq!(rc, 0, "SO_REUSEPORT: {}", std::io::Error::last_os_error());
        }
        let mut sa: libc::sockaddr_in = std::mem::zeroed();
        sa.sin_family = libc::AF_INET as libc::sa_family_t;
        sa.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::LOCALHOST).to_be();
        sa.sin_port = port.to_be();
        let mut len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        assert_eq!(libc::bind(fd, &sa as *const _ as *const libc::sockaddr, len), 0, "bind: {}", std::io::Error::last_os_error());
        assert_eq!(libc::getsockname(fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut len), 0);
        (held, SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, u16::from_be(sa.sin_port))))
    }
}

/// A port the OS chose, bound and never listening.
pub(crate) fn dead_port() -> DeadPort {
    let (held, addr) = bound(0, false);
    DeadPort { _held: held, addr }
}

/// A listener whose port stays this test's AFTER the listener has stopped:
/// the address answers while the listener lives and refuses from
/// [`stop_listening`] on, for as long as the `DeadPort` beside it is held (a
/// dropped listener's port alone would be free for the next socket — and
/// answer again). Two sockets share the port: the one that never listens
/// keeps it.
pub(crate) fn listener_on_a_held_port() -> (std::net::TcpListener, DeadPort) {
    let (held, addr) = bound(0, true);
    let (l, _) = bound(addr.port(), true);
    // SAFETY: listen on the bound descriptor this function owns.
    let rc = unsafe { libc::listen(l.as_raw_fd(), 16) };
    assert_eq!(rc, 0, "listen: {}", std::io::Error::last_os_error());
    (std::net::TcpListener::from(l), DeadPort { _held: held, addr })
}

/// THE LISTENER STOPS ANSWERING, now. Dropping it is not enough: a child
/// another thread forks at that moment inherits the descriptor until its
/// exec, and for that long the socket goes on listening — a connect is taken
/// into its queue instead of being refused. `shutdown` ends the listening
/// of the socket itself, whoever else holds a descriptor of it.
pub(crate) fn stop_listening(l: std::net::TcpListener) {
    // SAFETY: shutdown on the listener's own open descriptor.
    let rc = unsafe { libc::shutdown(l.as_raw_fd(), libc::SHUT_RDWR) };
    assert_eq!(rc, 0, "shutdown: {}", std::io::Error::last_os_error());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_dead_port_refuses_and_stays_reserved() {
        let dead = dead_port();
        for _ in 0..3 {
            let e = std::net::TcpStream::connect_timeout(&dead.addr, Duration::from_secs(1)).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::ConnectionRefused, "{e}");
        }
        // reserved: nobody else binds it while it is held
        assert!(std::net::TcpListener::bind(dead.addr).is_err());
    }

    #[test]
    fn a_listener_on_a_held_port_answers_then_refuses_and_keeps_its_port() {
        let (l, port) = listener_on_a_held_port();
        assert_eq!(l.local_addr().unwrap(), port.addr);
        assert!(std::net::TcpStream::connect_timeout(&port.addr, Duration::from_secs(1)).is_ok());
        // a copy of the descriptor lives on (what a forked child holds until its exec): refused all the same
        let inherited = l.try_clone().unwrap();
        stop_listening(l);
        for _ in 0..3 {
            let e = std::net::TcpStream::connect_timeout(&port.addr, Duration::from_secs(1)).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::ConnectionRefused, "{e}");
        }
        assert!(std::net::TcpListener::bind(port.addr).is_err());
        drop(inherited);
    }
}
