//! TCP and UDP. An address of the session itself is reached inside of it, everything else through the host.

use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::address::{plain, shown, unspecified};
use super::door::{self, Door};
use super::host::{HostSocket, in_progress};
use super::local::{Endpoint, Flavor, run};
use super::options::{Options, apply};
use super::policy::{Route, connect_through};
use super::sockets::{self, Domain, Protocol, SockRef, Type};
use super::{Incoming, Outgoing, SockAddr, Socket, Wait};
use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::file::{FileObject, Io, Stat, anon_stat};
use crate::mem::Use;
use crate::wait::{Attempt, WaitQueue};

/// The ports for those who take any: the first one, and how many there are.
const FIRST_FREE: u16 = 32_768;
const FREE: u16 = 28_232;

/// The most bytes that a datagram has room for behind its headers.
const LONGEST_V4: usize = 65_507;
const LONGEST_V6: usize = 65_527;

struct Bound {
    at: SocketAddr,
    /// Bound to `::` without IPv4.
    only_v6: bool,
    reuse: bool,
    end: Weak<Endpoint>,
}

impl Bound {
    /// True when a packet to `to` arrives here.
    fn takes(&self, to: SocketAddr) -> bool {
        let any = match self.at.ip() {
            IpAddr::V4(ip) => ip.is_unspecified() && to.is_ipv4(),
            IpAddr::V6(ip) => ip.is_unspecified() && (to.is_ipv6() || !self.only_v6),
        };
        self.at.port() == to.port() && (any || self.at.ip() == to.ip())
    }

    fn collides(&self, other: &Bound) -> bool {
        self.takes(other.at) || other.takes(self.at)
    }
}

/// The ports of the session.
pub(crate) struct Ports {
    tcp: Mutex<Vec<Bound>>,
    udp: Mutex<Vec<Bound>>,
    next: AtomicU16,
}

impl Default for Ports {
    fn default() -> Self {
        // Sessions begin at different places, because their servers share the ports of one computer.
        let next = AtomicU16::new(RandomState::new().hash_one(0) as u16);
        Self { tcp: Mutex::default(), udp: Mutex::default(), next }
    }
}

impl Ports {
    fn table(&self, tcp: bool) -> &Mutex<Vec<Bound>> {
        if tcp { &self.tcp } else { &self.udp }
    }

    fn bind(&self, tcp: bool, mut new: Bound) -> Result<SocketAddr> {
        let mut table = self.table(tcp).lock();
        table.retain(|b| b.end.strong_count() > 0);
        let free = |new: &Bound| {
            !table.iter().any(|b| {
                let listens = b.end.upgrade().is_some_and(|e| e.is_listening());
                b.collides(new) && !(b.reuse && new.reuse && !(tcp && listens))
            })
        };
        if new.at.port() == 0 {
            let found = (0..FREE).any(|_| {
                let port = FIRST_FREE + self.next.fetch_add(1, Ordering::Relaxed) % FREE;
                new.at.set_port(port);
                free(&new)
            });
            if !found {
                return Err(Errno::EADDRINUSE);
            }
        } else if !free(&new) {
            return Err(Errno::EADDRINUSE);
        }
        let at = new.at;
        table.push(new);
        Ok(at)
    }

    fn find(&self, tcp: bool, to: SocketAddr) -> Option<Arc<Endpoint>> {
        let table = self.table(tcp).lock();
        let mut found = table.iter().filter(|b| b.takes(to)).filter_map(|b| b.end.upgrade());
        if tcp { found.find(|e| e.is_listening()) } else { found.next() }
    }
}

impl Os {
    /// Whether a server of the session accepts connections on a port of `localhost`.
    pub fn has_server(&self, port: u16) -> bool {
        let addresses = [IpAddr::from(Ipv4Addr::LOCALHOST), Ipv6Addr::LOCALHOST.into()];
        addresses.into_iter().any(|ip| self.net.ports.find(true, SocketAddr::new(ip, port)).is_some())
    }
}

/// The address of the session in the network.
fn own_address(os: &Os, v4: bool) -> Option<IpAddr> {
    let all = os.interfaces().into_iter().flat_map(|i| i.addresses);
    all.map(|(ip, _)| ip).find(|ip| !ip.is_loopback() && ip.is_ipv4() == v4)
}

fn is_inside(ip: IpAddr) -> bool {
    ip.is_loopback() || ip.is_unspecified()
}

/// `0.0.0.0` as a target means this computer.
fn target_inside(to: SocketAddr) -> SocketAddr {
    match to.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => SocketAddr::new(Ipv4Addr::LOCALHOST.into(), to.port()),
        IpAddr::V6(ip) if ip.is_unspecified() => SocketAddr::new(Ipv6Addr::LOCALHOST.into(), to.port()),
        _ => to,
    }
}

#[derive(Default)]
pub(super) enum Link {
    /// Not connected, or connected inside of the session.
    #[default]
    None,
    /// A thread talks to a proxy.
    Working,
    Host(Arc<HostSocket>),
    /// A server that other computers reach.
    Door(Arc<Door>),
}

#[derive(Default)]
pub(crate) struct Outside {
    pub(super) link: Link,
    pub(super) is_stream: bool,
    /// Grows when the network has changed.
    pub(super) turn: u64,
    /// The network has changed, and the connection is gone.
    pub(super) is_cut: bool,
    /// The connection stands, and `connect` has said so.
    announced: bool,
    /// The connection stands inside of the session, and a `connect` that did not wait has only said that it is on its way.
    unreported: bool,
    pub(super) error: Option<Errno>,
    pub(super) remote: Option<SocketAddr>,
    /// The connection goes through a proxy, and the address of the way there is not one of the guest.
    is_proxied: bool,
    /// The address that its target gives to a packet socket.
    own: Option<IpAddr>,
}

pub(crate) struct InetSocket {
    domain: i32,
    tcp: bool,
    /// The side inside of the session. Its queue serves the whole socket.
    end: Arc<Endpoint>,
    outside: Arc<Mutex<Outside>>,
    options: Options,
    ino: u64,
}

impl InetSocket {
    pub fn new(domain: i32, kind: i32, protocol: i32) -> Result<InetSocket> {
        let tcp = match (kind, protocol) {
            (SOCK_STREAM, 0 | IPPROTO_TCP) => true,
            (SOCK_DGRAM, 0 | IPPROTO_UDP) => false,
            (SOCK_RAW, _) => return Err(Errno::EPERM),
            (SOCK_STREAM | SOCK_DGRAM, _) => return Err(Errno::EPROTONOSUPPORT),
            _ => return Err(Errno::ESOCKTNOSUPPORT),
        };
        let end = Endpoint::new(if tcp { Flavor::Stream } else { Flavor::Datagram });
        Ok(InetSocket {
            domain,
            tcp,
            end,
            outside: Arc::new(Mutex::new(Outside { is_stream: tcp, ..Outside::default() })),
            options: Options::default(),
            ino: Os::socket_inode(),
        })
    }

    fn accepted(&self, end: Arc<Endpoint>) -> InetSocket {
        let options = Options::default();
        options.copy_from(&self.options);
        InetSocket {
            domain: self.domain,
            tcp: true,
            end,
            outside: Arc::new(Mutex::new(Outside { is_stream: true, ..Outside::default() })),
            options,
            ino: Os::socket_inode(),
        }
    }

    /// A connection that came from another computer.
    fn arrived(&self, os: &Os, socket: sockets::Socket, from: SocketAddr) -> Result<InetSocket> {
        let new = self.accepted(Endpoint::new(Flavor::Stream));
        for (level, name, value) in new.options.all() {
            // An option that the host does not have changes the speed at most.
            let _ = apply(&SockRef::from(&socket), level, name, &value, self.domain);
        }
        let link = Link::Host(HostSocket::new(os, socket, new.end.queue.clone())?);
        {
            let mut o = new.outside.lock();
            (o.link, o.announced, o.remote) = (link, true, Some(from));
        }
        // A program of this computer comes over no network.
        if !from.ip().is_loopback() {
            os.net.outsides.add(&new.outside, &new.end.queue);
        }
        Ok(new)
    }

    fn door(&self) -> Option<Arc<Door>> {
        match &self.outside.lock().link {
            Link::Door(d) => Some(d.clone()),
            _ => None,
        }
    }

    fn host(&self) -> Option<Arc<HostSocket>> {
        match &self.outside.lock().link {
            Link::Host(h) => Some(h.clone()),
            _ => None,
        }
    }

    fn target(&self, to: &SockAddr) -> Result<SocketAddr> {
        let SockAddr::Inet(a) = to else { return Err(Errno::EAFNOSUPPORT) };
        if self.domain == AF_INET && a.is_ipv6() {
            return Err(Errno::EAFNOSUPPORT);
        }
        Ok(target_inside(plain(*a)))
    }

    /// The address that a target gives to a packet socket, if the app has not chosen one.
    fn sends_from(&self, own: Option<IpAddr>) {
        let is_open = matches!(self.end.local(), Some(SockAddr::Inet(a)) if a.ip().is_unspecified());
        self.outside.lock().own = own.filter(|_| is_open);
    }

    /// Gives the socket a port if it has none.
    fn ensure_bound(&self, os: &Os, ip: IpAddr) -> Result<()> {
        if self.end.local().is_none() {
            self.bind_to(os, SocketAddr::new(ip, 0))?;
        }
        Ok(())
    }

    fn bind_to(&self, os: &Os, at: SocketAddr) -> Result<()> {
        let bound = Bound {
            at,
            only_v6: self.domain == AF_INET6 && self.options.flag(IPPROTO_IPV6, IPV6_V6ONLY),
            reuse: self.options.flag(SOL_SOCKET, SO_REUSEADDR) || self.options.flag(SOL_SOCKET, SO_REUSEPORT),
            end: Arc::downgrade(&self.end),
        };
        let at = os.net.ports.bind(self.tcp, bound)?;
        self.end.set_local(Some(at.into()));
        Ok(())
    }

    fn new_host(&self, os: &Os, domain: i32) -> Result<Arc<HostSocket>> {
        let (family, kind, protocol) = (
            if domain == AF_INET { Domain::IPV4 } else { Domain::IPV6 },
            if self.tcp { Type::STREAM } else { Type::DGRAM },
            if self.tcp { Protocol::TCP } else { Protocol::UDP },
        );
        let socket = sockets::Socket::new(family, kind, Some(protocol))?;
        if domain == AF_INET6 {
            socket.set_only_v6(self.tcp)?;
        }
        for (level, name, value) in self.options.all() {
            // An option that the host does not have changes the speed at most. The connection matters more.
            let _ = apply(&SockRef::from(&socket), level, name, &value, domain);
        }
        HostSocket::new(os, socket, self.end.queue.clone())
    }

    /// The host socket of a UDP socket. It is made when the first packet leaves the session.
    fn udp_host(&self, os: &Os) -> Result<Arc<HostSocket>> {
        let mut o = self.outside.lock();
        if let Link::Host(h) = &o.link {
            return Ok(h.clone());
        }
        let (host, domain) = match self.new_host(os, self.domain) {
            Ok(h) => (h, self.domain),
            // The host has no IPv6.
            Err(_) if self.domain == AF_INET6 => (self.new_host(os, AF_INET)?, AF_INET),
            Err(e) => return Err(e),
        };
        let port = match self.end.local() {
            Some(SockAddr::Inet(a)) => a.port(),
            _ => 0,
        };
        let mut at = unspecified(domain);
        at.set_port(port);
        host.socket.set_reuse_address(self.options.flag(SOL_SOCKET, SO_REUSEADDR))?;
        // The port of the guest may be taken on the host. Then the host chooses one, and the guest keeps its own number.
        if host.socket.bind(&at.into()).is_err() {
            host.socket.bind(&unspecified(domain).into())?;
        }
        o.link = Link::Host(host.clone());
        drop(o);
        os.net.outsides.add(&self.outside, &self.end.queue);
        Ok(host)
    }

    fn connect_outside(&self, os: &Os, to: SocketAddr) -> Result<()> {
        // The network does not change between the look at it and the connection.
        let _still = os.net.policy.gate.read();
        match os.net.policy.route(to)? {
            Route::Direct(to) => {
                let host = self.new_host(os, if to.is_ipv4() { AF_INET } else { AF_INET6 })?;
                match host.socket.connect(&to.into()) {
                    Ok(()) => {}
                    Err(e) if in_progress(&e) => {}
                    Err(e) => return Err(e.into()),
                }
                let mut o = self.outside.lock();
                o.link = Link::Host(host);
                o.remote = Some(to);
                o.own = os.shown_address(to.is_ipv4());
                drop(o);
                os.net.outsides.add(&self.outside, &self.end.queue);
            }
            Route::Proxy(proxy, target) => {
                // On Linux, a socket has its own address and port as soon as `connect` has begun, and programs ask for them
                // while the connection is on its way.
                let interfaces = os.interfaces();
                let mut own = interfaces.iter().flat_map(|i| &i.addresses).map(|(ip, _)| *ip);
                let own = own.find(|ip| !ip.is_loopback()).unwrap_or(Ipv4Addr::LOCALHOST.into());
                self.ensure_bound(os, own)?;
                let turn = {
                    let mut o = self.outside.lock();
                    o.link = Link::Working;
                    o.remote = Some(to);
                    o.is_proxied = true;
                    o.turn
                };
                os.net.outsides.add(&self.outside, &self.end.queue);
                let (outside, queue, os) = (self.outside.clone(), self.end.queue.clone(), os.me.clone());
                std::thread::Builder::new().name("proxy".to_owned()).spawn(move || {
                    let is_wanted = || outside.lock().turn == turn;
                    let made = connect_through(&proxy, &target, &is_wanted).and_then(|s| {
                        let os = os.upgrade().ok_or(Errno::ECONNABORTED)?;
                        HostSocket::new(&os, s.into(), queue.clone())
                    });
                    let mut o = outside.lock();
                    match made {
                        _ if o.turn != turn => {}
                        Ok(h) => o.link = Link::Host(h),
                        Err(e) => (o.link, o.error) = (Link::None, Some(e)),
                    }
                    drop(o);
                    queue.notify();
                })?;
            }
        }
        Ok(())
    }

    /// Where the connection to the outside is now.
    fn progress(&self) -> Attempt<()> {
        let mut o = self.outside.lock();
        if let Some(e) = o.error.take() {
            o.link = Link::None;
            return Attempt::Done(Err(e));
        }
        let Link::Host(h) = &o.link else { return Attempt::Again(None) };
        let ready = h.poll();
        if ready & (POLLOUT | POLLERR | POLLHUP) == 0 {
            h.blocked(POLLOUT);
            return Attempt::Again(None);
        }
        if let Ok(Some(e)) = h.socket.take_error() {
            o.link = Link::None;
            return Attempt::Done(Err(e.into()));
        }
        if h.socket.peer_addr().is_err() {
            h.blocked(POLLOUT);
            return Attempt::Again(None);
        }
        o.announced = true;
        Attempt::Done(Ok(()))
    }
}

impl Drop for InetSocket {
    fn drop(&mut self) {
        self.end.close(self.tcp && self.options.cuts_off());
    }
}

impl Socket for InetSocket {
    fn domain(&self) -> i32 {
        self.domain
    }

    fn kind(&self) -> i32 {
        if self.tcp { SOCK_STREAM } else { SOCK_DGRAM }
    }

    fn protocol(&self) -> i32 {
        if self.tcp { IPPROTO_TCP } else { IPPROTO_UDP }
    }

    fn options(&self) -> &Options {
        &self.options
    }

    fn bind(&self, os: &Os, at: &SockAddr) -> Result<()> {
        let SockAddr::Inet(a) = at else { return Err(Errno::EAFNOSUPPORT) };
        if self.domain == AF_INET && a.is_ipv6() {
            return Err(Errno::EAFNOSUPPORT);
        }
        if self.end.local().is_some() {
            return Err(Errno::EINVAL);
        }
        let a = plain(*a);
        if a.port() != 0 && a.port() < 1024 {
            return Err(Errno::EACCES);
        }
        let own = os.interfaces().iter().any(|i| i.addresses.iter().any(|(ip, _)| *ip == a.ip()));
        if !is_inside(a.ip()) && !a.ip().is_multicast() && !own {
            return Err(Errno::EADDRNOTAVAIL);
        }
        self.bind_to(os, a)?;
        if !self.tcp && a.port() != 0 && door::is_public(os, a) {
            // Packets from other computers come also before the first one has left. Without a port there, none come.
            let _ = self.udp_host(os);
        }
        Ok(())
    }

    fn listen(&self, os: &Os, backlog: i32) -> Result<()> {
        if !self.tcp {
            return Err(Errno::EOPNOTSUPP);
        }
        self.ensure_bound(os, unspecified(self.domain).ip())?;
        self.end.listen(backlog)?;
        if self.door().is_none()
            && let Some(SockAddr::Inet(at)) = self.end.local()
        {
            let only_v6 = self.options.flag(IPPROTO_IPV6, IPV6_V6ONLY);
            let at =
                if self.domain == AF_INET6 && at.ip().is_unspecified() { shown(at, AF_INET6) } else { at };
            if let Some(door) = Door::open(os, at, only_v6, &self.end.queue) {
                self.outside.lock().link = Link::Door(Arc::new(door));
            }
        }
        Ok(())
    }

    fn accept(&self, os: &Os, wait: Wait) -> Result<Box<dyn FileObject>> {
        if !self.tcp {
            return Err(Errno::EOPNOTSUPP);
        }
        let door = self.door();
        let new = run(os, &self.end.queue, wait, || {
            if let Attempt::Done(r) = self.end.try_accept() {
                return Attempt::Done(r.map(|end| self.accepted(end)));
            }
            match door.as_ref().map(|d| d.accept()) {
                None | Some(Ok(None)) => Attempt::Again(None),
                Some(Ok(Some((socket, from)))) => Attempt::Done(self.arrived(os, socket, from)),
                Some(Err(e)) => Attempt::Done(Err(e.into())),
            }
        })?;
        Ok(Box::new(new))
    }

    fn connect(&self, os: &Os, to: &SockAddr, wait: Wait) -> Result<()> {
        if !self.tcp {
            if *to == SockAddr::Unspecified {
                self.end.disconnect();
                let mut o = self.outside.lock();
                (o.remote, o.own) = (None, None);
                return Ok(());
            }
            let to = self.target(to)?;
            self.end.disconnect();
            if is_inside(to.ip()) {
                self.ensure_bound(
                    os,
                    if to.is_ipv4() { Ipv4Addr::LOCALHOST.into() } else { Ipv6Addr::LOCALHOST.into() },
                )?;
                match os.net.ports.find(false, to) {
                    Some(e) => self.end.aim(&e, to.into()),
                    None => self.end.set_remote(Some(to.into())),
                }
                self.sends_from(Some(to.ip()));
                return Ok(());
            }
            os.net.policy.route(to)?;
            self.ensure_bound(os, unspecified(self.domain).ip())?;
            self.udp_host(os)?;
            self.outside.lock().remote = Some(to);
            // Apps read the address of the device from a socket that has a target.
            self.sends_from(own_address(os, to.is_ipv4()));
            return Ok(());
        }
        if self.end.is_connected() {
            let is_new = std::mem::take(&mut self.outside.lock().unreported);
            return if is_new { Ok(()) } else { Err(Errno::EISCONN) };
        }
        if self.end.is_listening() {
            return Err(Errno::EINVAL);
        }
        let under_way = {
            let o = self.outside.lock();
            match o.link {
                Link::None if o.error.is_none() => false,
                _ if o.announced => return Err(Errno::EISCONN),
                _ => true,
            }
        };
        if under_way {
            return match self.progress() {
                Attempt::Done(r) => r,
                Attempt::Again(_) if matches!(wait, Wait::No) => Err(Errno::EALREADY),
                Attempt::Again(_) => run(os, &self.end.queue, wait, || self.progress()),
            };
        }
        let to = self.target(to)?;
        // TCP on Linux never has the answer of the other side at once, also not on the same device. Programs wait for the
        // event that tells the result.
        let waits = !matches!(wait, Wait::No);
        if let Some(server) = os.net.ports.find(true, to)
            && (is_inside(to.ip())
                || os.interfaces().iter().any(|i| i.addresses.iter().any(|(ip, _)| *ip == to.ip())))
        {
            self.ensure_bound(os, to.ip())?;
            run(os, &server.queue, wait, || match server.offer(&self.end, to.into()) {
                Ok(true) => Attempt::Done(Ok(())),
                Ok(false) => Attempt::Again(None),
                Err(e) => Attempt::Done(Err(e)),
            })?;
            if waits {
                return Ok(());
            }
            self.outside.lock().unreported = true;
            return Err(Errno::EINPROGRESS);
        }
        if is_inside(to.ip()) {
            if waits {
                return Err(Errno::ECONNREFUSED);
            }
            self.outside.lock().error = Some(Errno::ECONNREFUSED);
            self.end.queue.notify();
            return Err(Errno::EINPROGRESS);
        }
        self.connect_outside(os, to)?;
        match run(os, &self.end.queue, wait, || self.progress()) {
            Err(Errno::EAGAIN) if matches!(wait, Wait::No) => Err(Errno::EINPROGRESS),
            Ok(()) if matches!(wait, Wait::No) => {
                // On a phone, no other computer answers before this call returns. The next call tells it.
                self.outside.lock().announced = false;
                Err(Errno::EINPROGRESS)
            }
            other => other,
        }
    }

    fn local_address(&self) -> Result<SockAddr> {
        let (is_proxied, own) = {
            let o = self.outside.lock();
            (o.is_proxied, o.own)
        };
        let host = if self.tcp && !is_proxied { self.host() } else { None };
        let mut at = match (host.and_then(|h| h.socket.local_addr().ok()?.as_socket()), self.end.local()) {
            (Some(a), _) => plain(a),
            (None, Some(SockAddr::Inet(a))) => a,
            _ => return Ok(unspecified(self.domain).into()),
        };
        if let Some(own) = own {
            at.set_ip(own);
        }
        Ok(shown(at, self.domain).into())
    }

    fn remote_address(&self) -> Result<SockAddr> {
        if let Some(SockAddr::Inet(a)) = self.end.remote() {
            return Ok(shown(a, self.domain).into());
        }
        let o = self.outside.lock();
        match o.remote {
            // The address that the guest asked for, not that of a proxy.
            Some(a) if !self.tcp || matches!(&o.link, Link::Host(h) if h.socket.peer_addr().is_ok()) => {
                Ok(shown(a, self.domain).into())
            }
            _ => Err(Errno::ENOTCONN),
        }
    }

    fn send(&self, os: &Os, m: Outgoing<'_>, wait: Wait) -> Result<usize> {
        if !m.rights.is_empty() {
            return Err(Errno::EINVAL);
        }
        if self.tcp {
            let Some(h) = self.host() else {
                // The lock ends here: the send can wait for room, and other threads read from the socket meanwhile.
                let (is_working, error) = {
                    let mut o = self.outside.lock();
                    (matches!(o.link, Link::Working), if o.is_cut { o.error.take() } else { None })
                };
                if let Some(e) = error {
                    return Err(e);
                }
                return if is_working {
                    Err(Errno::EAGAIN)
                } else if !self.end.is_connected() {
                    Err(Errno::EPIPE)
                } else {
                    self.end.send(os, Outgoing { to: None, ..m }, wait)
                };
            };
            let mut sent = 0;
            let result = run(os, &self.end.queue, wait, || {
                let _use = Use::of(m.bytes);
                while sent < m.bytes.len() {
                    match h.socket.send(&m.bytes[sent..]) {
                        Ok(n) => sent += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            h.blocked(POLLOUT);
                            return Attempt::Again(None);
                        }
                        Err(e) => return Attempt::Done(Err(e.into())),
                    }
                }
                Attempt::Done(Ok(sent))
            });
            os.net.traffic.count_sent(sent);
            return if sent > 0 { Ok(sent) } else { result };
        }
        let to = match m.to {
            Some(to) => self.target(to)?,
            None => match (self.end.remote(), self.outside.lock().remote) {
                (Some(SockAddr::Inet(a)), _) => a,
                (_, Some(a)) => a,
                _ => return Err(Errno::EDESTADDRREQ),
            },
        };
        if is_inside(to.ip()) {
            if m.bytes.len() > if to.is_ipv4() { LONGEST_V4 } else { LONGEST_V6 } {
                return Err(Errno::EMSGSIZE);
            }
            self.ensure_bound(os, unspecified(self.domain).ip())?;
            let from = match self.end.local() {
                Some(SockAddr::Inet(a)) if a.ip().is_unspecified() => SocketAddr::new(to.ip(), a.port()),
                Some(SockAddr::Inet(a)) => a,
                _ => return Err(Errno::EIO),
            };
            // Nobody listens: the packet is lost, and the sender does not hear of it.
            let Some(target) = os.net.ports.find(false, to) else { return Ok(m.bytes.len()) };
            // The same when a connected socket gets it from somebody who is not its partner.
            if let Some(SockAddr::Inet(partner)) = target.remote()
                && plain(partner) != plain(from)
            {
                return Ok(m.bytes.len());
            }
            return target.deliver(os, &target.queue, Outgoing { to: None, ..m }, Some(from.into()), wait);
        }
        if let Some(e) = self.outside.lock().error.take() {
            return Err(e);
        }
        self.ensure_bound(os, unspecified(self.domain).ip())?;
        run(os, &self.end.queue, wait, || {
            // The network can change while there is no room for the packet.
            let _still = os.net.policy.gate.read();
            let way = os.net.policy.route(to).and_then(|way| match way {
                Route::Direct(to) => Ok((to, self.udp_host(os)?)),
                Route::Proxy(..) => Err(Errno::ENETUNREACH),
            });
            let (to, h) = match way {
                Ok(way) => way,
                Err(e) => return Attempt::Done(Err(e)),
            };
            let v6 = h.socket.local_addr().is_ok_and(|a| a.is_ipv6());
            let to = if v6 { shown(to, AF_INET6) } else { to };
            let _use = Use::of(m.bytes);
            match h.socket.send_to(m.bytes, &to.into()) {
                Ok(n) => {
                    os.net.traffic.count_sent(n);
                    Attempt::Done(Ok(n))
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    h.blocked(POLLOUT);
                    Attempt::Again(None)
                }
                Err(e) => Attempt::Done(Err(e.into())),
            }
        })
    }

    fn receive(&self, os: &Os, buf: &mut [u8], flags: i32, wait: Wait) -> Result<Incoming> {
        let peek = flags & MSG_PEEK != 0;
        let none = |len| Incoming { len, from: None, rights: vec![], credentials: false, flags: 0 };
        run(os, &self.end.queue, wait, || {
            let host = self.host();
            if !self.tcp || host.is_none() {
                if self.tcp && !self.end.is_connected() {
                    let mut o = self.outside.lock();
                    let e = o.error.take();
                    return match o.link {
                        Link::Working => Attempt::Again(None),
                        // The error comes once, and then the connection is at its end.
                        _ if o.is_cut && e.is_none() => Attempt::Done(Ok(none(0))),
                        _ => Attempt::Done(Err(e.unwrap_or(Errno::ENOTCONN))),
                    };
                }
                if !self.tcp
                    && let Some(e) = self.outside.lock().error.take()
                {
                    return Attempt::Done(Err(e));
                }
                match self.end.try_receive(buf, flags) {
                    Attempt::Done(r) => {
                        return Attempt::Done(r.map(|mut i| {
                            if let Some(SockAddr::Inet(a)) = i.from {
                                i.from = Some(shown(a, self.domain).into());
                            }
                            i
                        }));
                    }
                    Attempt::Again(t) if host.is_none() => return Attempt::Again(t),
                    Attempt::Again(_) => {}
                }
            }
            let Some(h) = host else { return Attempt::Again(None) };
            let received = h.receive(buf, peek);
            if let (Ok((n, _)), false) = (&received, peek) {
                os.net.traffic.count_received(*n);
            }
            match received {
                Ok((n, _)) if self.tcp => Attempt::Done(Ok(none(n))),
                Ok((n, from)) => {
                    let from = from.map(|a| shown(plain(a), self.domain).into());
                    let want = match self.outside.lock().remote {
                        Some(r) => from == Some(shown(r, self.domain).into()),
                        None => true,
                    };
                    // A connected socket hears only its partner.
                    if want {
                        Attempt::Done(Ok(Incoming { from, ..none(n) }))
                    } else {
                        Attempt::Again(Some(std::time::Instant::now()))
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    h.blocked(POLLIN);
                    Attempt::Again(None)
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                    Attempt::Again(Some(std::time::Instant::now()))
                }
                // Windows says so when the buffer is too small, after it has filled it.
                Err(e) if !self.tcp && Errno::from(io_copy(&e)) == Errno::EMSGSIZE => {
                    Attempt::Done(Ok(Incoming { flags: MSG_TRUNC, ..none(buf.len()) }))
                }
                Err(e) => Attempt::Done(Err(e.into())),
            }
        })
    }

    fn shutdown(&self, how: i32) -> Result<()> {
        let Some(h) = self.host().filter(|_| self.tcp) else {
            let mut o = self.outside.lock();
            if matches!(o.link, Link::Door(_)) {
                o.link = Link::None;
            }
            drop(o);
            return self.end.shutdown(how, self.tcp);
        };
        let how = match how {
            SHUT_RD => std::net::Shutdown::Read,
            SHUT_WR => std::net::Shutdown::Write,
            _ => std::net::Shutdown::Both,
        };
        h.socket.shutdown(how)?;
        self.end.queue.notify();
        Ok(())
    }

    fn take_error(&self) -> Option<Errno> {
        let mut o = self.outside.lock();
        if let Some(e) = o.error.take() {
            return Some(e);
        }
        match &o.link {
            Link::Host(h) => h.socket.take_error().ok().flatten().map(Errno::from),
            _ => None,
        }
    }

    fn listening(&self) -> bool {
        self.end.is_listening()
    }

    fn apply_option(&self, os: &Os, level: i32, name: i32, value: &[u8]) -> Result<()> {
        if level == IPPROTO_TCP && !self.tcp {
            return Err(Errno::ENOPROTOOPT);
        }
        let joins = matches!(
            (level, name),
            (IPPROTO_IP, IP_ADD_MEMBERSHIP | IP_DROP_MEMBERSHIP)
                | (IPPROTO_IPV6, IPV6_JOIN_GROUP | IPV6_LEAVE_GROUP)
        );
        let host = if joins && !self.tcp && self.network_allowed(os) {
            Some(self.udp_host(os)?)
        } else {
            self.host()
        };
        match host {
            Some(h) => apply(&SockRef::from(&h.socket), level, name, value, self.domain),
            None => Ok(()),
        }
    }
}

impl InetSocket {
    fn network_allowed(&self, os: &Os) -> bool {
        os.network_policy() == super::NetworkPolicy::Host
    }
}

fn io_copy(e: &std::io::Error) -> std::io::Error {
    std::io::Error::from_raw_os_error(e.raw_os_error().unwrap_or(0))
}

impl FileObject for InetSocket {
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
        let (host, working, failed) = {
            let o = self.outside.lock();
            let host = if let Link::Host(h) = &o.link { Some(h.clone()) } else { None };
            (host, matches!(o.link, Link::Working), o.error.is_some())
        };
        if failed {
            return POLLIN | POLLOUT | POLLERR | POLLHUP;
        }
        if working {
            return 0;
        }
        let Some(h) = host else {
            let waits = self.door().is_some_and(|d| d.is_ready());
            return self.end.poll() | if waits { POLLIN | POLLRDNORM } else { 0 };
        };
        let mut ready = h.poll();
        if self.tcp {
            if ready & POLLIN != 0 && h.at_end() {
                ready |= POLLRDHUP;
            }
        } else {
            ready |= self.end.poll();
        }
        ready
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.end.queue)
    }

    fn watch(&self, _os: &Os, events: u32) {
        if let Some(h) = self.host() {
            h.watch(events);
        } else if let Some(d) = self.door() {
            d.watch(events);
        }
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        let mut unread = self.end.unread();
        if let Some(h) = self.host() {
            let mut buf = vec![0; 65536];
            unread += h.receive(&mut buf, true).map_or(0, |(n, _)| n);
        }
        super::socket_ioctl(io.os, unread, request, data)
    }
}
