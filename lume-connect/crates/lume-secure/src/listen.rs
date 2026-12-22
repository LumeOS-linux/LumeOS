//! A listener that only hears one network interface.
//!
//! Listening on the address of an interface is not enough: Linux answers for any of its own
//! addresses on every interface, so a virtual machine or a container reaches the home address of
//! the desktop through its bridge. Tied to the interface, the kernel hands it only what came in
//! through that one, whatever address was dialled.

use std::io;
use std::net::{SocketAddrV4, TcpListener};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// `SO_BINDTOIFINDEX`: `SO_BINDTODEVICE` by index, so an interface that took the name of another
/// one meanwhile is never the one tied to.
const SO_BINDTOIFINDEX: libc::c_int = 62;

/// Listens on `addr`, only for connections that come in through interface `ifindex`. Needs no
/// privilege (Linux 5.7). An error leaves nothing listening: never fall back to a plain bind.
///
/// Once the interface is gone the listener hears nothing, also when one of the same name comes
/// back (it has another index): the caller watches the interfaces and listens again.
///
/// The listener is non-blocking, ready for `tokio::net::TcpListener::from_std`.
pub fn listen_on_interface(ifindex: u32, addr: SocketAddrV4) -> io::Result<TcpListener> {
    let index = libc::c_int::try_from(ifindex)
        .ok()
        .filter(|i| *i > 0)
        // Zero would untie it: every interface.
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not an interface index"))?;
    // SAFETY: plain socket call; the descriptor is owned right away.
    let fd = unsafe {
        let fd = libc::socket(
            libc::AF_INET,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd)
    };
    set(&fd, libc::SO_REUSEADDR, 1)?;
    set(&fd, SO_BINDTOIFINDEX, index)?;
    let sa = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: addr.port().to_be(),
        sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(addr.ip().octets()) },
        sin_zero: [0; 8],
    };
    // SAFETY: `sa` is a valid sockaddr_in of the size given.
    let bound = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const sa).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    // SAFETY: a valid descriptor.
    if bound < 0 || unsafe { libc::listen(fd.as_raw_fd(), 128) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(TcpListener::from(fd))
}

fn set(fd: &OwnedFd, option: libc::c_int, value: libc::c_int) -> io::Result<()> {
    // SAFETY: a valid descriptor and a c_int of its size.
    let r = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            (&raw const value).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpStream};
    use std::time::Duration;

    fn index(name: &str) -> Option<u32> {
        std::fs::read_to_string(format!("/sys/class/net/{name}/ifindex")).ok()?.trim().parse().ok()
    }

    #[test]
    fn it_hears_its_own_interface_and_no_other() {
        let any = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        let on_lo = listen_on_interface(index("lo").unwrap(), any).unwrap();
        let port = on_lo.local_addr().unwrap().port();
        let dial = |port| TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2));
        assert!(dial(port).is_ok());

        // The same port on another interface is another listener, and loopback does not reach it.
        let other = std::fs::read_dir("/sys/class/net")
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .find(|n| n != "lo" && index(n).is_some());
        let Some(other) = other else {
            eprintln!("only lo here: the other half is not tested");
            return;
        };
        let _second = listen_on_interface(
            index(&other).unwrap(),
            SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port),
        )
        .expect("the same port on another interface");
        drop(on_lo);
        assert!(dial(port).is_err(), "a listener of {other} was reached through lo");
    }

    #[test]
    fn no_interface_is_an_error_not_every_interface() {
        let any = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        assert_eq!(listen_on_interface(0, any).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(listen_on_interface(u32::MAX, any).is_err());
    }
}
