//! Sockets. Unix sockets and the loopback network live in the session, so two sessions never meet on a port. Other TCP and
//! UDP traffic uses sockets of the host, as far as the [`NetworkPolicy`] allows it. [`OpenPorts`] says who
//! outside of the session reaches a server that listens on more than the loopback address.

mod address;
mod change;
mod door;
#[cfg_attr(target_os = "wasi", path = "host_web.rs")]
mod host;
mod inet;
mod interfaces;
mod local;
mod netlink;
mod options;
mod policy;
mod query;
#[cfg_attr(target_os = "wasi", path = "sockets_web.rs")]
mod sockets;
mod system;
pub(crate) mod tables;
mod text;
mod traffic;

use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, OpenFile, next_inode};

pub use address::{SockAddr, UnixAddr};
pub use door::{OpenPort, OpenPorts, PortSink};
pub use interfaces::{Connection, Interface};
pub use policy::{Lookup, NetworkPolicy, Proxy, ProxyKind, name_of};
pub use system::{LogLine, LogSink};
pub use text::{read_ip, write_ip};
pub use traffic::Traffic;

pub(crate) use local::LocalNames;
use local::{Endpoint, Flavor, UnixSocket};

/// Things that travel beside the bytes of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// `SCM_RIGHTS`: descriptors. The receiver gets new numbers.
    Rights(Vec<Fd>),
    /// `SCM_CREDENTIALS`.
    Credentials { pid: i32, uid: u32, gid: u32 },
}

/// What `recvmsg` returns beside the bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Received {
    /// Bytes put into the buffer. With `MSG_TRUNC` in the call it is the whole length of the datagram.
    pub len: usize,
    pub from: Option<SockAddr>,
    pub control: Vec<Control>,
    /// `MSG_TRUNC` and similar bits.
    pub flags: i32,
}

/// The network of one session.
#[derive(Default)]
pub(crate) struct Net {
    pub names: LocalNames,
    pub ports: inet::Ports,
    pub policy: policy::PolicyState,
    // A browser has no sockets, and nobody listens to them.
    #[cfg_attr(target_os = "wasi", allow(dead_code))]
    pub reactor: Mutex<std::sync::Weak<host::Reactor>>,
    pub known: interfaces::Known,
    pub shown: parking_lot::RwLock<interfaces::Connection>,
    pub system: system::Sockets,
    pub traffic: traffic::Counters,
    pub doors: door::Doors,
    pub outsides: change::Outsides,
}

/// One message on its way through a socket.
pub(crate) struct Outgoing<'a> {
    pub bytes: &'a [u8],
    pub to: Option<&'a SockAddr>,
    pub rights: Vec<Arc<OpenFile>>,
}

pub(crate) struct Incoming {
    pub len: usize,
    pub from: Option<SockAddr>,
    pub rights: Vec<Arc<OpenFile>>,
    pub credentials: bool,
    pub flags: i32,
}

/// What every kind of socket can do. `wait` says until when a call may sleep: `Ok(None)` for ever, `Err` not at all.
pub(crate) trait Socket: FileObject {
    fn domain(&self) -> i32;
    fn kind(&self) -> i32;
    fn protocol(&self) -> i32;
    fn options(&self) -> &options::Options;
    fn bind(&self, os: &Os, at: &SockAddr) -> Result<()>;
    fn listen(&self, os: &Os, backlog: i32) -> Result<()>;
    fn accept(&self, os: &Os, wait: Wait) -> Result<Box<dyn FileObject>>;
    fn connect(&self, os: &Os, to: &SockAddr, wait: Wait) -> Result<()>;
    fn local_address(&self) -> Result<SockAddr>;
    fn remote_address(&self) -> Result<SockAddr>;
    fn send(&self, os: &Os, message: Outgoing<'_>, wait: Wait) -> Result<usize>;
    fn receive(&self, os: &Os, buf: &mut [u8], flags: i32, wait: Wait) -> Result<Incoming>;
    fn shutdown(&self, how: i32) -> Result<()>;
    fn take_error(&self) -> Option<Errno>;
    fn listening(&self) -> bool;
    /// Hands an option to the host socket, if there is one.
    fn apply_option(&self, _os: &Os, _level: i32, _name: i32, _value: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// How long a call on a socket may sleep.
#[derive(Clone, Copy)]
pub(crate) enum Wait {
    No,
    Until(Option<Instant>),
}

pub(crate) fn as_socket(file: &OpenFile) -> Result<&dyn Socket> {
    if let Some(s) = file.downcast::<UnixSocket>() {
        return Ok(s);
    }
    if let Some(s) = file.downcast::<inet::InetSocket>() {
        return Ok(s);
    }
    if let Some(s) = file.downcast::<netlink::NetlinkSocket>() {
        return Ok(s);
    }
    Err(Errno::ENOTSOCK)
}

fn socket_wait(file: &OpenFile, socket: &dyn Socket, flags: i32, option: i32) -> Wait {
    if file.nonblocking() || flags & MSG_DONTWAIT != 0 {
        return Wait::No;
    }
    Wait::Until(socket.options().timeout(option).and_then(|t| Instant::now().checked_add(t)))
}

/// A wait that ends without an answer says `EAGAIN` for sockets, not `ETIMEDOUT`.
fn timed_out(e: Errno) -> Errno {
    if e == Errno::ETIMEDOUT { Errno::EAGAIN } else { e }
}

impl Os {
    fn install_socket(&self, object: Box<dyn FileObject>, flags: i32) -> Result<Fd> {
        let ino = object.stat()?.ino;
        let file = OpenFile::new(self, object, O_RDWR | flags & SOCK_NONBLOCK, format!("socket:[{ino}]"));
        self.install(file, flags & SOCK_CLOEXEC != 0)
    }

    /// `socket`. `kind` may have `SOCK_NONBLOCK` and `SOCK_CLOEXEC`.
    pub fn socket(&self, domain: i32, kind: i32, protocol: i32) -> Result<Fd> {
        let (flags, kind) = (kind & !SOCK_TYPE_MASK, kind & SOCK_TYPE_MASK);
        if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
            return Err(Errno::EINVAL);
        }
        let object: Box<dyn FileObject> = match domain {
            AF_UNIX => Box::new(UnixSocket::new(Endpoint::new(Flavor::of(kind)?), kind)),
            AF_INET | AF_INET6 if self.is_internet_forbidden() => return Err(Errno::EPERM),
            AF_INET | AF_INET6 => Box::new(inet::InetSocket::new(domain, kind, protocol)?),
            AF_NETLINK => Box::new(netlink::NetlinkSocket::new(kind, protocol)?),
            AF_PACKET => return Err(Errno::EPERM),
            _ => return Err(Errno::EAFNOSUPPORT),
        };
        self.install_socket(object, flags)
    }

    /// `socketpair`, for Unix sockets.
    pub fn socketpair(&self, domain: i32, kind: i32, protocol: i32) -> Result<(Fd, Fd)> {
        if domain != AF_UNIX {
            return Err(Errno::EOPNOTSUPP);
        }
        if protocol != 0 && protocol != AF_UNIX {
            return Err(Errno::EPROTONOSUPPORT);
        }
        let (flags, kind) = (kind & !SOCK_TYPE_MASK, kind & SOCK_TYPE_MASK);
        let (a, b) = (Endpoint::new(Flavor::of(kind)?), Endpoint::new(Flavor::of(kind)?));
        Endpoint::join(&a, &b);
        let first = self.install_socket(Box::new(UnixSocket::new(a, kind)), flags)?;
        match self.install_socket(Box::new(UnixSocket::new(b, kind)), flags) {
            Ok(second) => Ok((first, second)),
            Err(e) => {
                self.close(first)?;
                Err(e)
            }
        }
    }

    pub fn bind(&self, fd: Fd, at: &SockAddr) -> Result<()> {
        as_socket(&*self.file(fd)?)?.bind(self, at)
    }

    pub fn listen(&self, fd: Fd, backlog: i32) -> Result<()> {
        as_socket(&*self.file(fd)?)?.listen(self, backlog)
    }

    /// `accept4`. Returns the new socket and the address of the other side.
    pub fn accept(&self, fd: Fd, flags: i32) -> Result<(Fd, SockAddr)> {
        if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
            return Err(Errno::EINVAL);
        }
        let file = self.file(fd)?;
        let socket = as_socket(&file)?;
        let wait = socket_wait(&file, socket, 0, SO_RCVTIMEO);
        let new = self.blocked(fd, || socket.accept(self, wait)).map_err(timed_out)?;
        let new = self.install_socket(new, flags)?;
        let from =
            as_socket(&*self.file(new)?)?.remote_address().unwrap_or(SockAddr::Unix(UnixAddr::Unnamed));
        Ok((new, from))
    }

    pub fn connect(&self, fd: Fd, to: &SockAddr) -> Result<()> {
        let file = self.file(fd)?;
        let socket = as_socket(&file)?;
        let wait = socket_wait(&file, socket, 0, SO_SNDTIMEO);
        self.blocked(fd, || socket.connect(self, to, wait)).map_err(|e| match e {
            // The connection goes on in the background, as after a call that never waits.
            Errno::ETIMEDOUT if matches!(wait, Wait::Until(Some(_))) => Errno::EINPROGRESS,
            e => e,
        })
    }

    pub fn getsockname(&self, fd: Fd) -> Result<SockAddr> {
        as_socket(&*self.file(fd)?)?.local_address()
    }

    pub fn getpeername(&self, fd: Fd) -> Result<SockAddr> {
        as_socket(&*self.file(fd)?)?.remote_address()
    }

    pub fn shutdown(&self, fd: Fd, how: i32) -> Result<()> {
        if !(SHUT_RD..=SHUT_RDWR).contains(&how) {
            return Err(Errno::EINVAL);
        }
        as_socket(&*self.file(fd)?)?.shutdown(how)
    }

    /// `sendto` and `send`.
    pub fn sendto(&self, fd: Fd, bytes: &[u8], flags: i32, to: Option<&SockAddr>) -> Result<usize> {
        self.sendmsg(fd, bytes, flags, to, &[])
    }

    /// `sendmsg`. The caller joins the parts of the message.
    pub fn sendmsg(
        &self,
        fd: Fd,
        bytes: &[u8],
        flags: i32,
        to: Option<&SockAddr>,
        control: &[Control],
    ) -> Result<usize> {
        let file = self.file(fd)?;
        let socket = as_socket(&file)?;
        let mut rights = vec![];
        for c in control {
            match c {
                Control::Rights(fds) if fds.len() + rights.len() > 253 => return Err(Errno::EINVAL),
                Control::Rights(fds) => {
                    for &fd in fds {
                        rights.push(self.file(fd)?);
                    }
                }
                Control::Credentials { pid, uid, gid } => {
                    let i = &self.identity;
                    if i.uid != 0 && (*pid, *uid, *gid) != (i.pid, i.uid, i.gid) {
                        return Err(Errno::EPERM);
                    }
                }
            }
        }
        let wait = socket_wait(&file, socket, flags, SO_SNDTIMEO);
        self.blocked(fd, || socket.send(self, Outgoing { bytes, to, rights }, wait)).map_err(timed_out)
    }

    /// `recvfrom` and `recv`.
    pub fn recvfrom(&self, fd: Fd, buf: &mut [u8], flags: i32) -> Result<(usize, Option<SockAddr>)> {
        let r = self.recvmsg(fd, buf, flags)?;
        Ok((r.len, r.from))
    }

    /// `recvmsg`. The caller spreads the bytes over its parts.
    pub fn recvmsg(&self, fd: Fd, buf: &mut [u8], flags: i32) -> Result<Received> {
        if flags & MSG_ERRQUEUE != 0 {
            return Err(Errno::EAGAIN);
        }
        let file = self.file(fd)?;
        let socket = as_socket(&file)?;
        if flags & MSG_OOB != 0 {
            return Err(Errno::EINVAL);
        }
        let wait = socket_wait(&file, socket, flags, SO_RCVTIMEO);
        let mut got = self.blocked(fd, || socket.receive(self, buf, flags, wait)).map_err(timed_out)?;
        if flags & MSG_WAITALL != 0 && socket.kind() == SOCK_STREAM && got.len > 0 {
            while got.len < buf.len() && got.rights.is_empty() {
                match self.blocked(fd, || socket.receive(self, &mut buf[got.len..], flags, wait)) {
                    Ok(more) if more.len > 0 => {
                        got.len += more.len;
                        got.rights = more.rights;
                    }
                    _ => break,
                }
            }
        }
        let mut control = vec![];
        if got.credentials && socket.options().flag(SOL_SOCKET, SO_PASSCRED) {
            let i = &self.identity;
            control.push(Control::Credentials { pid: i.pid, uid: i.uid, gid: i.gid });
        }
        if !got.rights.is_empty() {
            let cloexec = flags & MSG_CMSG_CLOEXEC != 0;
            let fds: Result<Vec<Fd>> = got.rights.into_iter().map(|f| self.install(f, cloexec)).collect();
            control.push(Control::Rights(fds?));
        }
        Ok(Received { len: got.len, from: got.from, control, flags: got.flags })
    }

    /// `setsockopt` with the bytes that the guest gives.
    pub fn setsockopt(&self, fd: Fd, level: i32, name: i32, value: &[u8]) -> Result<()> {
        let file = self.file(fd)?;
        let socket = as_socket(&file)?;
        options::check(level, name, value)?;
        socket.apply_option(self, level, name, value)?;
        socket.options().set(level, name, value);
        Ok(())
    }

    /// `getsockopt`. Returns the bytes of the value.
    pub fn getsockopt(&self, fd: Fd, level: i32, name: i32) -> Result<Vec<u8>> {
        let file = self.file(fd)?;
        let socket = as_socket(&file)?;
        let int = |n: i32| Ok(n.to_le_bytes().to_vec());
        if level == SOL_SOCKET {
            match name {
                SO_ERROR => return int(socket.take_error().map_or(0, Errno::raw)),
                SO_TYPE => return int(socket.kind()),
                SO_DOMAIN => return int(socket.domain()),
                SO_PROTOCOL => return int(socket.protocol()),
                SO_ACCEPTCONN => return int(socket.listening() as i32),
                SO_PEERSEC => return Ok((crate::context_of(self.identity.uid) + "\0").into_bytes()),
                SO_PEERCRED => {
                    let i = &self.identity;
                    let connected = socket.domain() == AF_UNIX && socket.remote_address().is_ok();
                    let (pid, uid, gid) =
                        if connected { (i.pid, i.uid, i.gid) } else { (0, u32::MAX, u32::MAX) };
                    return Ok([pid.to_le_bytes(), uid.to_le_bytes(), gid.to_le_bytes()].concat());
                }
                _ => {}
            }
        }
        socket.options().get(level, name, socket.domain(), socket.kind())
    }

    pub(crate) fn socket_inode() -> u64 {
        next_inode()
    }
}

/// `read` on a socket is `recv` without flags.
fn read_socket(socket: &dyn Socket, io: &crate::file::Io<'_>, buf: &mut [u8]) -> Result<usize> {
    let wait = if io.nonblock { Wait::No } else { socket_wait(io.file, socket, 0, SO_RCVTIMEO) };
    // Descriptors that come with the bytes are closed, as on Linux.
    socket.receive(io.os, buf, 0, wait).map(|r| r.len).map_err(timed_out)
}

fn write_socket(socket: &dyn Socket, io: &crate::file::Io<'_>, buf: &[u8]) -> Result<usize> {
    let wait = if io.nonblock { Wait::No } else { socket_wait(io.file, socket, 0, SO_SNDTIMEO) };
    socket.send(io.os, Outgoing { bytes: buf, to: None, rights: vec![] }, wait).map_err(timed_out)
}

fn socket_ioctl(os: &Os, unread: usize, request: u32, data: &mut [u8]) -> Result<i32> {
    if let Some(r) = netlink::interface_ioctl(os, request, data) {
        return r.map(|()| 0);
    }
    if request != FIONREAD {
        return Err(Errno::ENOTTY);
    }
    data.get_mut(..4)
        .ok_or(Errno::EFAULT)?
        .copy_from_slice(&(unread.min(i32::MAX as usize) as i32).to_le_bytes());
    Ok(0)
}
