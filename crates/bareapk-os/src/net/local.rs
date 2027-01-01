//! Connections inside the session: Unix sockets, and the loopback network of TCP and UDP.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::options::Options;
use super::system::System;
use super::{Incoming, Outgoing, SockAddr, Socket, UnixAddr, Wait};
use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::file::{FileObject, Io, OpenFile, Stat, anon_stat};
use crate::fs::names;
use crate::wait::{Attempt, WaitQueue, wait_for};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Flavor {
    Stream,
    Datagram,
    /// Connected as a stream, with the borders of messages kept.
    Packets,
}

impl Flavor {
    pub fn of(kind: i32) -> Result<Flavor> {
        match kind {
            SOCK_STREAM => Ok(Flavor::Stream),
            // Linux makes a raw Unix socket a datagram socket.
            SOCK_DGRAM | SOCK_RAW => Ok(Flavor::Datagram),
            SOCK_SEQPACKET => Ok(Flavor::Packets),
            _ => Err(Errno::ESOCKTNOSUPPORT),
        }
    }
}

struct Packet {
    bytes: Vec<u8>,
    read: usize,
    from: Option<SockAddr>,
    rights: Vec<Arc<OpenFile>>,
}

struct State {
    inbox: VecDeque<Packet>,
    /// Unread bytes in the inbox.
    filled: usize,
    limit: usize,
    /// Nothing more will come.
    ended: bool,
    /// The other side has cut the connection off.
    reset: bool,
    /// The owner reads no more than what is there.
    read_done: bool,
    /// Nothing more goes into the inbox, and whoever sends gets an error.
    read_shut: bool,
    write_shut: bool,
    peer: Weak<Endpoint>,
    connected: bool,
    local: Option<SockAddr>,
    remote: Option<SockAddr>,
    /// For a socket that listens: how many may wait, and who does.
    backlog: Option<(usize, VecDeque<Arc<Endpoint>>)>,
}

/// One end of a connection inside the session.
pub(crate) struct Endpoint {
    pub flavor: Flavor,
    pub queue: Arc<WaitQueue>,
    /// The system itself is on this end.
    system: Option<System>,
    state: Mutex<State>,
}

const LIMIT: usize = 212_992;
const MAX_DATAGRAM: usize = 65_507 + 28;

impl Endpoint {
    pub fn new(flavor: Flavor) -> Arc<Endpoint> {
        Arc::new(Endpoint::make(flavor, None))
    }

    pub fn system(flavor: Flavor, system: System) -> Arc<Endpoint> {
        Arc::new(Endpoint::make(flavor, Some(system)))
    }

    fn make(flavor: Flavor, system: Option<System>) -> Endpoint {
        Endpoint {
            system,
            flavor,
            queue: Arc::default(),
            state: Mutex::new(State {
                inbox: VecDeque::new(),
                filled: 0,
                limit: LIMIT,
                ended: false,
                reset: false,
                read_done: false,
                read_shut: false,
                write_shut: false,
                peer: Weak::new(),
                connected: false,
                local: None,
                remote: None,
                backlog: None,
            }),
        }
    }

    /// Connects two ends that nobody else has seen yet.
    pub fn join(a: &Arc<Endpoint>, b: &Arc<Endpoint>) {
        for (one, other) in [(a, b), (b, a)] {
            let mut s = one.state.lock();
            s.peer = Arc::downgrade(other);
            s.connected = true;
        }
    }

    pub fn local(&self) -> Option<SockAddr> {
        self.state.lock().local.clone()
    }

    pub fn set_local(&self, at: Option<SockAddr>) {
        self.state.lock().local = at;
    }

    pub fn remote(&self) -> Option<SockAddr> {
        self.state.lock().remote.clone()
    }

    pub fn set_remote(&self, to: Option<SockAddr>) {
        self.state.lock().remote = to;
    }

    pub fn is_connected(&self) -> bool {
        self.state.lock().connected
    }

    pub fn is_listening(&self) -> bool {
        self.state.lock().backlog.is_some()
    }

    pub fn listen(&self, backlog: i32) -> Result<()> {
        let mut s = self.state.lock();
        if s.connected {
            return Err(Errno::EINVAL);
        }
        let max = backlog.clamp(1, 4096) as usize;
        match &mut s.backlog {
            Some((old, _)) => *old = max,
            None => s.backlog = Some((max, VecDeque::new())),
        }
        Ok(())
    }

    /// Connects `client` to a socket that listens. `false` when its list is full.
    pub fn offer(self: &Arc<Self>, client: &Arc<Endpoint>, remote: SockAddr) -> Result<bool> {
        let server = Endpoint::new(self.flavor);
        {
            let mut s = self.state.lock();
            let local = s.local.clone();
            let Some((max, waiting)) = &mut s.backlog else { return Err(Errno::ECONNREFUSED) };
            if waiting.len() > *max {
                return Ok(false);
            }
            {
                let mut n = server.state.lock();
                // The address that the client has called, not the wildcard that the server is bound to.
                n.local = Some(remote.clone()).filter(|r| matches!(r, SockAddr::Inet(_))).or(local);
                n.remote = client.local();
            }
            Endpoint::join(client, &server);
            client.set_remote(Some(remote));
            waiting.push_back(server);
        }
        self.queue.notify();
        client.queue.notify();
        Ok(true)
    }

    /// Takes a connection that waits.
    pub fn try_accept(&self) -> Attempt<Arc<Endpoint>> {
        let mut s = self.state.lock();
        if s.read_shut {
            return Attempt::Done(Err(Errno::EINVAL));
        }
        let new = match &mut s.backlog {
            None => return Attempt::Done(Err(Errno::EINVAL)),
            Some((_, waiting)) => waiting.pop_front(),
        };
        drop(s);
        let Some(new) = new else { return Attempt::Again(None) };
        // There is room for another one.
        self.queue.notify();
        Attempt::Done(Ok(new))
    }

    pub fn accept(&self, os: &Os, wait: Wait) -> Result<Arc<Endpoint>> {
        run(os, &self.queue, wait, || self.try_accept())
    }

    /// Sends to the connected end.
    pub fn send(&self, os: &Os, m: Outgoing<'_>, wait: Wait) -> Result<usize> {
        let (peer, from) = {
            let s = self.state.lock();
            if s.write_shut {
                return Err(Errno::EPIPE);
            }
            if !s.connected {
                return Err(Errno::ENOTCONN);
            }
            (s.peer.upgrade(), s.local.clone())
        };
        let gone = if self.flavor == Flavor::Datagram { Errno::ECONNREFUSED } else { Errno::EPIPE };
        let peer = peer.ok_or(gone)?;
        peer.deliver(os, &self.queue, m, from, wait)
    }

    /// Puts a message into the inbox of this end. `sender` is the queue that hears when there is room again.
    pub fn deliver(
        &self,
        os: &Os,
        sender: &WaitQueue,
        m: Outgoing<'_>,
        from: Option<SockAddr>,
        wait: Wait,
    ) -> Result<usize> {
        if self.system == Some(System::Log) {
            os.net.system.log(m.bytes);
            return Ok(m.bytes.len());
        }
        let whole = self.flavor != Flavor::Stream;
        if whole && m.bytes.len() > MAX_DATAGRAM.max(LIMIT - 32) {
            return Err(Errno::EMSGSIZE);
        }
        let mut rights = m.rights;
        let mut sent = 0;
        let mut attempt = || {
            let mut s = self.state.lock();
            if s.read_shut || s.reset {
                let gone = if self.flavor == Flavor::Datagram { Errno::ECONNREFUSED } else { Errno::EPIPE };
                return Attempt::Done(if sent > 0 { Ok(sent) } else { Err(gone) });
            }
            let room = s.limit.saturating_sub(s.filled);
            let left = m.bytes.len() - sent;
            if whole {
                // A datagram that is larger than the free room may still go into an empty inbox.
                if left > room && !s.inbox.is_empty() || s.inbox.len() >= 512 {
                    return Attempt::Again(None);
                }
                let packet = Packet {
                    bytes: m.bytes.to_vec(),
                    read: 0,
                    from: from.clone(),
                    rights: std::mem::take(&mut rights),
                };
                s.filled += left;
                s.inbox.push_back(packet);
                sent = left;
                return Attempt::Done(Ok(sent));
            }
            let n = room.min(left);
            if n > 0 || (left == 0 && !rights.is_empty()) {
                let part = &m.bytes[sent..sent + n];
                match s.inbox.back_mut() {
                    Some(last) if rights.is_empty() && last.bytes.len() + n <= 1 << 16 => {
                        last.bytes.extend_from_slice(part)
                    }
                    _ => s.inbox.push_back(Packet {
                        bytes: part.to_vec(),
                        read: 0,
                        from: None,
                        rights: std::mem::take(&mut rights),
                    }),
                }
                s.filled += n;
                sent += n;
                drop(s);
                self.queue.notify();
            }
            if sent == m.bytes.len() { Attempt::Done(Ok(sent)) } else { Attempt::Again(None) }
        };
        let result = run(os, sender, wait, &mut attempt);
        self.queue.notify();
        match result {
            Err(_) if sent > 0 && !whole => Ok(sent),
            other => other,
        }
    }

    pub fn receive(&self, os: &Os, buf: &mut [u8], flags: i32, wait: Wait) -> Result<Incoming> {
        run(os, &self.queue, wait, || self.try_receive(buf, flags))
    }

    /// One look at the inbox.
    pub fn try_receive(&self, buf: &mut [u8], flags: i32) -> Attempt<Incoming> {
        let mut s = self.state.lock();
        let nothing = Incoming { len: 0, from: None, rights: vec![], credentials: false, flags: 0 };
        if self.flavor != Flavor::Datagram && !s.connected && !s.ended {
            return Attempt::Done(Err(if self.flavor == Flavor::Stream {
                Errno::EINVAL
            } else {
                Errno::ENOTCONN
            }));
        }
        if s.inbox.is_empty() {
            if s.reset {
                s.reset = false;
                return Attempt::Done(Err(Errno::ECONNRESET));
            }
            if s.ended || s.read_done {
                return Attempt::Done(Ok(nothing));
            }
            return Attempt::Again(None);
        }
        let peek = flags & MSG_PEEK != 0;
        let (mut n, mut taken, mut rights, mut from, mut out) = (0, 0, vec![], None, 0);
        if self.flavor != Flavor::Stream {
            let p = &s.inbox[0];
            n = p.bytes.len().min(buf.len());
            buf[..n].copy_from_slice(&p.bytes[..n]);
            if p.bytes.len() > n {
                out |= MSG_TRUNC;
            }
            taken = p.bytes.len();
            from = p.from.clone();
            rights = p.rights.clone();
            if flags & MSG_TRUNC != 0 {
                n = taken;
            }
            if !peek {
                s.inbox.pop_front();
            }
        } else {
            let mut at = 0;
            while at < s.inbox.len() && (n < buf.len() || at == 0) {
                let p = &mut s.inbox[at];
                // Descriptors never come together with bytes that were sent before them.
                if !p.rights.is_empty() {
                    if n > 0 {
                        break;
                    }
                    rights = if peek { p.rights.clone() } else { std::mem::take(&mut p.rights) };
                }
                let k = (p.bytes.len() - p.read).min(buf.len() - n);
                buf[n..n + k].copy_from_slice(&p.bytes[p.read..p.read + k]);
                n += k;
                if peek {
                    at += 1;
                } else {
                    p.read += k;
                    taken += k;
                    if p.read < p.bytes.len() {
                        break;
                    }
                    s.inbox.pop_front();
                }
                if !rights.is_empty() || buf.is_empty() {
                    break;
                }
            }
        }
        if !peek {
            s.filled -= taken;
            let peer = s.peer.upgrade();
            drop(s);
            // Whoever sends may have waited for room.
            self.queue.notify();
            if let Some(p) = peer {
                p.queue.notify();
            }
        }
        Attempt::Done(Ok(Incoming { len: n, from, rights, credentials: true, flags: out }))
    }

    /// `is_tcp` is for a connection whose sender never hears that the other side only stops to read: TCP has no message for it.
    pub fn shutdown(&self, how: i32, is_tcp: bool) -> Result<()> {
        let peer = {
            let mut s = self.state.lock();
            let aims = self.flavor == Flavor::Datagram && s.remote.is_some();
            let is_open = s.connected || s.backlog.is_some() || aims;
            // Linux does the work before it gives the error, and programs wake a thread that receives datagrams with it.
            if is_open || self.flavor == Flavor::Datagram {
                s.read_done |= how != SHUT_WR;
                s.write_shut |= how != SHUT_RD;
                s.read_shut |= s.read_done && (!is_tcp || s.write_shut || s.backlog.is_some());
            }
            if !is_open {
                drop(s);
                self.queue.notify();
                return Err(Errno::ENOTCONN);
            }
            s.peer.upgrade()
        };
        if let Some(p) = peer {
            if how != SHUT_RD {
                p.state.lock().ended = true;
            }
            p.queue.notify();
        }
        self.queue.notify();
        Ok(())
    }

    /// The socket is closed. The other side reads what is left and then the end, or an error if the connection is `cut` off,
    /// as it always is with data unread.
    pub fn close(&self, cut: bool) {
        let (peer, unread, waiting) = {
            let mut s = self.state.lock();
            s.read_done = true;
            s.read_shut = true;
            s.write_shut = true;
            let unread = !s.inbox.is_empty();
            s.inbox.clear();
            s.filled = 0;
            (s.peer.upgrade(), unread, s.backlog.take())
        };
        for w in waiting.into_iter().flat_map(|(_, w)| w) {
            w.close(false);
        }
        if let Some(p) = peer
            && self.flavor != Flavor::Datagram
        {
            let mut s = p.state.lock();
            s.ended = true;
            s.reset |= unread || cut;
            drop(s);
            p.queue.notify();
        }
        self.queue.notify();
    }

    pub fn disconnect(&self) {
        let mut s = self.state.lock();
        s.peer = Weak::new();
        s.connected = false;
        s.remote = None;
    }

    /// Connects a datagram socket: a default target.
    pub fn aim(&self, target: &Arc<Endpoint>, remote: SockAddr) {
        let mut s = self.state.lock();
        s.peer = Arc::downgrade(target);
        s.connected = true;
        s.remote = Some(remote);
    }

    pub fn unread(&self) -> usize {
        let s = self.state.lock();
        if self.flavor == Flavor::Stream { s.filled } else { s.inbox.front().map_or(0, |p| p.bytes.len()) }
    }

    pub fn poll(&self) -> u32 {
        let s = self.state.lock();
        let mut ready = 0;
        if let Some((_, waiting)) = &s.backlog {
            return if waiting.is_empty() { 0 } else { POLLIN | POLLRDNORM };
        }
        if !s.inbox.is_empty() || s.ended || s.read_done || s.reset {
            ready |= POLLIN | POLLRDNORM;
        }
        if s.ended || s.read_done {
            ready |= POLLRDHUP;
        }
        if s.reset {
            ready |= POLLERR;
        }
        let peer = s.peer.upgrade();
        let (connected, write_shut) = (s.connected, s.write_shut);
        let ended = s.ended;
        drop(s);
        let gone = connected && peer.is_none();
        if self.flavor != Flavor::Datagram && (gone || !connected || (ended && write_shut)) {
            ready |= POLLHUP;
        }
        let room = match &peer {
            Some(p) if self.flavor != Flavor::Datagram || !std::ptr::eq(self, &**p) => {
                let p = p.state.lock();
                p.read_shut || p.filled * 4 < p.limit * 3
            }
            _ => true,
        };
        if room {
            ready |= POLLOUT | POLLWRNORM;
        }
        ready
    }
}

/// Runs an attempt once, and then waits as far as the caller allows it.
pub(crate) fn run<T>(
    os: &Os,
    queue: &WaitQueue,
    wait: Wait,
    mut attempt: impl FnMut() -> Attempt<T>,
) -> Result<T> {
    match attempt() {
        Attempt::Done(r) => r,
        Attempt::Again(_) => match wait {
            Wait::No => Err(Errno::EAGAIN),
            Wait::Until(deadline) => wait_for(&os.task(), &[queue], deadline, attempt),
        },
    }
}

/// Unix names of the session: paths without links, or abstract names.
#[derive(Default)]
pub(crate) struct LocalNames {
    all: Mutex<HashMap<UnixAddr, Weak<Endpoint>>>,
}

impl LocalNames {
    /// The sockets with a name, as `/proc/net/unix` shows them.
    pub fn table(&self) -> Vec<u8> {
        const LISTENS: u32 = 0x1_0000;
        let mut lines: Vec<Vec<u8>> = Vec::new();
        for (name, end) in &*self.all.lock() {
            let Some(end) = end.upgrade() else { continue };
            let (sign, name): (&[u8], &[u8]) = match name {
                UnixAddr::Unnamed => continue,
                UnixAddr::Abstract(name) => (b"@", name),
                UnixAddr::Path(path) => (b"", path),
            };
            let kind = match end.flavor {
                Flavor::Stream => SOCK_STREAM,
                Flavor::Datagram => SOCK_DGRAM,
                Flavor::Packets => SOCK_SEQPACKET,
            };
            let flags = if end.is_listening() { LISTENS } else { 0 };
            let line = format!("{:016x}: {:08X} {:08X} {flags:08X} {kind:04X} 01 {:5} ", 0, 2, 0, 0);
            // The zeros that a name without a file can have are shown like the first one.
            let name: Vec<u8> = name.iter().map(|b| if *b == 0 { b'@' } else { *b }).collect();
            lines.push([line.as_bytes(), sign, &name, b"\n"].concat());
        }
        lines.sort_unstable();
        lines.insert(0, b"Num       RefCount Protocol Flags    Type St Inode Path\n".to_vec());
        lines.concat()
    }
}

pub(crate) struct UnixSocket {
    end: Arc<Endpoint>,
    kind: i32,
    options: Options,
    ino: u64,
}

impl UnixSocket {
    pub fn new(end: Arc<Endpoint>, kind: i32) -> UnixSocket {
        UnixSocket { end, kind, options: Options::default(), ino: Os::socket_inode() }
    }

    fn find(&self, os: &Os, name: &SockAddr) -> Result<Arc<Endpoint>> {
        let SockAddr::Unix(name) = name else { return Err(Errno::EINVAL) };
        let key = match name {
            UnixAddr::Unnamed => return Err(Errno::EINVAL),
            UnixAddr::Abstract(_) => name.clone(),
            UnixAddr::Path(p) => {
                if let Some(e) = os.net.system.find(p) {
                    return if e.flavor == self.end.flavor { Ok(e) } else { Err(Errno::EPROTOTYPE) };
                }
                let place = os.walk_at(AT_FDCWD, &names::from_bytes(p), true)?;
                let stat = place.fs.stat(os, &place.rel);
                let known = UnixAddr::Path(names::to_bytes(&place.path).into_owned());
                if !os.net.names.all.lock().contains_key(&known) && stat?.mode & S_IFMT != S_IFSOCK {
                    return Err(Errno::ECONNREFUSED);
                }
                known
            }
        };
        let end = os.net.names.all.lock().get(&key).and_then(Weak::upgrade).ok_or(Errno::ECONNREFUSED)?;
        if end.flavor != self.end.flavor { Err(Errno::EPROTOTYPE) } else { Ok(end) }
    }

    /// A name for a socket that sends or connects without one, only with `SO_PASSCRED`. Others stay without a name.
    fn name(&self) -> SockAddr {
        self.end.local().unwrap_or(SockAddr::Unix(UnixAddr::Unnamed))
    }
}

impl Drop for UnixSocket {
    fn drop(&mut self) {
        self.end.close(false);
    }
}

impl Socket for UnixSocket {
    fn domain(&self) -> i32 {
        AF_UNIX
    }

    fn kind(&self) -> i32 {
        self.kind
    }

    fn protocol(&self) -> i32 {
        0
    }

    fn options(&self) -> &Options {
        &self.options
    }

    fn bind(&self, os: &Os, at: &SockAddr) -> Result<()> {
        let SockAddr::Unix(name) = at else { return Err(Errno::EINVAL) };
        if self.end.local().is_some() {
            return Err(Errno::EINVAL);
        }
        let key = match name {
            UnixAddr::Unnamed => {
                // The kernel chooses five hexadecimal digits.
                UnixAddr::Abstract(format!("{:05x}", self.ino & 0xf_ffff).into_bytes())
            }
            UnixAddr::Abstract(_) => {
                if os.net.names.all.lock().get(name).is_some_and(|e| e.strong_count() > 0) {
                    return Err(Errno::EADDRINUSE);
                }
                name.clone()
            }
            UnixAddr::Path(p) => {
                match os.mknodat(AT_FDCWD, p, S_IFSOCK | 0o777) {
                    Err(Errno::EEXIST) => return Err(Errno::EADDRINUSE),
                    other => other?,
                }
                let place = os.walk_at(AT_FDCWD, &names::from_bytes(p), true)?;
                UnixAddr::Path(names::to_bytes(&place.path).into_owned())
            }
        };
        let shown = if let UnixAddr::Path(_) = name { name.clone() } else { key.clone() };
        self.end.set_local(Some(SockAddr::Unix(shown)));
        let mut all = os.net.names.all.lock();
        all.retain(|_, e| e.strong_count() > 0);
        all.insert(key, Arc::downgrade(&self.end));
        Ok(())
    }

    fn listen(&self, _os: &Os, backlog: i32) -> Result<()> {
        if self.end.flavor == Flavor::Datagram {
            return Err(Errno::EOPNOTSUPP);
        }
        if self.end.local().is_none() {
            return Err(Errno::EINVAL);
        }
        self.end.listen(backlog)
    }

    fn accept(&self, os: &Os, wait: Wait) -> Result<Box<dyn FileObject>> {
        if self.end.flavor == Flavor::Datagram {
            return Err(Errno::EOPNOTSUPP);
        }
        Ok(Box::new(UnixSocket::new(self.end.accept(os, wait)?, self.kind)))
    }

    fn connect(&self, os: &Os, to: &SockAddr, wait: Wait) -> Result<()> {
        if self.end.flavor == Flavor::Datagram {
            if *to == SockAddr::Unspecified {
                self.end.disconnect();
                return Ok(());
            }
            self.end.aim(&self.find(os, to)?, to.clone());
            return Ok(());
        }
        if self.end.is_connected() {
            return Err(Errno::EISCONN);
        }
        if self.end.is_listening() {
            return Err(Errno::EINVAL);
        }
        let server = self.find(os, to)?;
        run(os, &server.queue, wait, || match server.offer(&self.end, to.clone()) {
            Ok(true) => Attempt::Done(Ok(())),
            Ok(false) => Attempt::Again(None),
            Err(e) => Attempt::Done(Err(e)),
        })?;
        if server.system == Some(System::Names) {
            os.serve_names(server.accept(os, Wait::No)?);
        }
        Ok(())
    }

    fn local_address(&self) -> Result<SockAddr> {
        Ok(self.name())
    }

    fn remote_address(&self) -> Result<SockAddr> {
        if !self.end.is_connected() {
            return Err(Errno::ENOTCONN);
        }
        Ok(self.end.remote().unwrap_or(SockAddr::Unix(UnixAddr::Unnamed)))
    }

    fn send(&self, os: &Os, m: Outgoing<'_>, wait: Wait) -> Result<usize> {
        match m.to {
            Some(to) if self.end.flavor == Flavor::Datagram => {
                let target = self.find(os, to)?;
                target.deliver(os, &target.queue, m, self.end.local(), wait)
            }
            Some(_) if self.end.is_connected() => Err(Errno::EISCONN),
            Some(_) => Err(Errno::EOPNOTSUPP),
            None => self.end.send(os, m, wait),
        }
    }

    fn receive(&self, os: &Os, buf: &mut [u8], flags: i32, wait: Wait) -> Result<Incoming> {
        self.end.receive(os, buf, flags, wait)
    }

    fn shutdown(&self, how: i32) -> Result<()> {
        self.end.shutdown(how, false)
    }

    fn take_error(&self) -> Option<Errno> {
        None
    }

    fn listening(&self) -> bool {
        self.end.is_listening()
    }
}

impl FileObject for UnixSocket {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        super::read_socket(self, io, buf)
    }

    fn write(&self, io: &Io<'_>, buf: &[u8]) -> Result<usize> {
        super::write_socket(self, io, buf)
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(S_IFSOCK, self.ino))
    }

    fn poll(&self, _os: &Os) -> u32 {
        self.end.poll()
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.end.queue)
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        super::socket_ioctl(io.os, self.end.unread(), request, data)
    }
}
