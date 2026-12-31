//! Connections to servers for pages: directly, or through the proxy of the device, which also looks up the names.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use polling::{Event, Events, Poller};
use socket2::{Domain, Protocol, Socket, Type};

use super::proxy::{Kind, Proxy};

/// How the pages of a device reach servers.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Way {
    Off,
    Direct,
    Proxy(Proxy),
}

/// What went wrong, in the words of the browser.
pub(super) type Words = &'static str;

pub(super) const REFUSED: Words = "net::ERR_CONNECTION_REFUSED";
const NO_NETWORK: Words = "net::ERR_INTERNET_DISCONNECTED";
const NO_NAME: Words = "net::ERR_NAME_NOT_RESOLVED";
const NO_PROXY: Words = "net::ERR_PROXY_CONNECTION_FAILED";
const NO_TUNNEL: Words = "net::ERR_TUNNEL_CONNECTION_FAILED";

/// How long a server or a proxy may take for each answer.
const PATIENCE: Duration = Duration::from_secs(60);
/// The next address of a name gets its turn after this time, because some never answer.
const NEXT: Duration = Duration::from_millis(250);

/// Somebody who can stop a connection on its way.
pub(super) trait Guard {
    /// Hears whom to wake. False if there must be no connection any more.
    fn begins(&self, poller: &Arc<Poller>) -> bool;
    /// Hears of a connection that stands, before anything goes through it. False as above.
    fn holds(&self, stream: &Arc<TcpStream>) -> bool;
    fn is_stopped(&self) -> bool;
}

impl Way {
    pub fn read(proxy: Option<&str>, is_offline: bool) -> Result<Way, String> {
        match proxy {
            _ if is_offline => Ok(Way::Off),
            None => Ok(Way::Direct),
            Some(text) => Proxy::read(text).map(Way::Proxy),
        }
    }

    /// The proxy that takes a request for a page without encryption as it is.
    pub fn web_proxy(&self) -> Option<&Proxy> {
        match self {
            Way::Proxy(proxy) if proxy.kind == Kind::Http => Some(proxy),
            _ => None,
        }
    }

    /// Opens a connection to a server.
    pub fn open(&self, host: &str, port: u16, guard: &impl Guard) -> Result<Arc<TcpStream>, Words> {
        match self {
            Way::Off => Err(NO_NETWORK),
            Way::Direct => {
                let addresses = (host, port).to_socket_addrs().map_err(|_| NO_NAME)?;
                let stream = race(&addresses.collect::<Vec<_>>(), guard).map_err(|e| words(&e))?;
                hold(stream, guard)
            }
            Way::Proxy(proxy) => {
                let stream = proxy.open(guard)?;
                let is_done = match proxy.kind {
                    Kind::Http => ask_for_tunnel(&stream, proxy, host, port),
                    Kind::Socks5 => ask_socks(&stream, proxy, host, port),
                };
                is_done.and_then(|()| stream.set_read_timeout(None)).map_err(|_| NO_TUNNEL)?;
                Ok(stream)
            }
        }
    }
}

impl Proxy {
    /// Opens a connection to the proxy itself.
    pub fn open(&self, guard: &impl Guard) -> Result<Arc<TcpStream>, Words> {
        let addresses = (self.host.as_str(), self.port).to_socket_addrs().map_err(|_| NO_PROXY)?;
        let stream = race(&addresses.collect::<Vec<_>>(), guard).map_err(|_| NO_PROXY)?;
        stream.set_read_timeout(Some(PATIENCE)).map_err(|_| NO_PROXY)?;
        hold(stream, guard)
    }

    /// The header that says who asks.
    pub fn authorization(&self) -> Option<String> {
        let (name, word) = self.login.as_ref()?;
        Some(format!("Proxy-Authorization: Basic {}\r\n", BASE64_STANDARD.encode(format!("{name}:{word}"))))
    }
}

fn hold(stream: TcpStream, guard: &impl Guard) -> Result<Arc<TcpStream>, Words> {
    let stream = Arc::new(stream);
    if guard.holds(&stream) { Ok(stream) } else { Err("net::ERR_NETWORK_CHANGED") }
}

fn words(error: &io::Error) -> Words {
    match error.kind() {
        ErrorKind::ConnectionRefused => REFUSED,
        ErrorKind::TimedOut => "net::ERR_CONNECTION_TIMED_OUT",
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::AddrNotAvailable => {
            "net::ERR_ADDRESS_UNREACHABLE"
        }
        ErrorKind::NetworkDown => NO_NETWORK,
        ErrorKind::NotFound => NO_NAME,
        _ => "net::ERR_CONNECTION_FAILED",
    }
}

/// Sockets that are about to connect. The poller must forget each one before it closes.
struct Racers {
    poller: Arc<Poller>,
    sockets: Vec<Option<Socket>>,
}

impl Racers {
    fn start(&mut self, to: SocketAddr) -> io::Result<()> {
        let socket = Socket::new(Domain::for_address(to), Type::STREAM, Some(Protocol::TCP))?;
        socket.set_nonblocking(true)?;
        match socket.connect(&to.into()) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock || is_under_way(&e) => {}
            Err(e) => return Err(e),
        }
        // SAFETY: `take` and `drop` take the socket out of the poller before it closes.
        unsafe { self.poller.add(&socket, Event::writable(self.sockets.len())) }?;
        self.sockets.push(Some(socket));
        Ok(())
    }

    fn take(&mut self, key: usize) -> io::Result<Option<Socket>> {
        let Some(socket) = self.sockets.get_mut(key).and_then(Option::take) else { return Ok(None) };
        self.poller.delete(&socket)?;
        Ok(Some(socket))
    }

    fn is_empty(&self) -> bool {
        self.sockets.iter().all(Option::is_none)
    }
}

impl Drop for Racers {
    fn drop(&mut self) {
        for key in 0..self.sockets.len() {
            // It closes in every case, and the poller goes with the last of them.
            let _ = self.take(key);
        }
    }
}

#[cfg(unix)]
fn is_under_way(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EINPROGRESS)
}

/// Windows says `WouldBlock`.
#[cfg(not(unix))]
fn is_under_way(_: &io::Error) -> bool {
    false
}

/// Connects to the first of these addresses that answers.
fn race(addresses: &[SocketAddr], guard: &impl Guard) -> io::Result<TcpStream> {
    let aborted = || io::Error::from(ErrorKind::ConnectionAborted);
    let poller = Arc::new(Poller::new()?);
    if !guard.begins(&poller) {
        return Err(aborted());
    }
    let mut racers = Racers { poller, sockets: Vec::new() };
    let (mut waiting, mut last) = (in_turns(addresses).into_iter(), io::Error::from(ErrorKind::NotFound));
    let mut events = Events::new();
    let end = Instant::now() + PATIENCE;
    let mut next = Instant::now();
    loop {
        if racers.is_empty() || Instant::now() >= next {
            match waiting.next() {
                Some(to) => match racers.start(to) {
                    Ok(()) => next = Instant::now() + NEXT,
                    Err(e) => {
                        last = e;
                        continue;
                    }
                },
                None if racers.is_empty() => return Err(last),
                None => next = end,
            }
        }
        let now = Instant::now();
        if now >= end {
            return Err(ErrorKind::TimedOut.into());
        }
        events.clear();
        match racers.poller.wait(&mut events, Some(next.min(end).saturating_duration_since(now))) {
            Err(e) if e.kind() != ErrorKind::Interrupted => return Err(e),
            _ => {}
        }
        if guard.is_stopped() {
            return Err(aborted());
        }
        for event in events.iter() {
            let Some(socket) = racers.take(event.key)? else { continue };
            let failure = match socket.take_error()? {
                None => socket.peer_addr().err(),
                error => error,
            };
            match failure {
                None => {
                    socket.set_nonblocking(false)?;
                    // It only makes small messages faster.
                    let _ = socket.set_tcp_nodelay(true);
                    return Ok(socket.into());
                }
                Some(e) => last = e,
            }
        }
    }
}

/// Addresses of both kinds in turns, because one of the two can lead nowhere. The first one stays the first.
fn in_turns(all: &[SocketAddr]) -> Vec<SocketAddr> {
    let first = all.first().is_some_and(SocketAddr::is_ipv6);
    let (one, two): (Vec<_>, Vec<_>) = all.iter().copied().partition(|a| a.is_ipv6() == first);
    let count = one.len().max(two.len());
    (0..count).flat_map(|n| [one.get(n).copied(), two.get(n).copied()]).flatten().collect()
}

fn refused() -> io::Error {
    ErrorKind::ConnectionRefused.into()
}

/// `host:port`, with the brackets that an address of the new kind needs.
pub(super) fn authority(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

fn ask_for_tunnel(mut stream: &TcpStream, proxy: &Proxy, host: &str, port: u16) -> io::Result<()> {
    /// An answer has nothing but a few headers.
    const LONGEST: usize = 16 << 10;
    let to = authority(host, port);
    let login = proxy.authorization().unwrap_or_default();
    stream.write_all(format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n{login}\r\n").as_bytes())?;
    // One byte at a time, because what follows the empty line belongs to the browser.
    let (mut answer, mut byte) = (Vec::new(), [0]);
    while !answer.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        answer.push(byte[0]);
        if answer.len() > LONGEST {
            return Err(refused());
        }
    }
    let status = answer.split(|c| *c == b' ').nth(1);
    if status.is_some_and(|s| s.starts_with(b"2")) { Ok(()) } else { Err(refused()) }
}

fn ask_socks(mut stream: &TcpStream, proxy: &Proxy, host: &str, port: u16) -> io::Result<()> {
    let text = |out: &mut Vec<u8>, text: &str| {
        out.push(u8::try_from(text.len()).map_err(|_| refused())?);
        out.extend(text.as_bytes());
        io::Result::Ok(())
    };
    stream.write_all(if proxy.login.is_some() { &[5, 2, 0, 2] } else { &[5, 1, 0] })?;
    let mut two = [0; 2];
    stream.read_exact(&mut two)?;
    match (two, &proxy.login) {
        ([5, 0], _) => {}
        ([5, 2], Some((name, word))) => {
            let mut login = vec![1];
            text(&mut login, name)?;
            text(&mut login, word)?;
            stream.write_all(&login)?;
            stream.read_exact(&mut two)?;
            if two[1] != 0 {
                return Err(refused());
            }
        }
        _ => return Err(refused()),
    }
    let mut order = vec![5, 1, 0];
    match host.parse() {
        Ok(IpAddr::V4(ip)) => {
            order.push(1);
            order.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            order.push(4);
            order.extend(ip.octets());
        }
        Err(_) => {
            order.push(3);
            text(&mut order, host)?;
        }
    }
    order.extend(port.to_be_bytes());
    stream.write_all(&order)?;
    let mut head = [0; 4];
    stream.read_exact(&mut head)?;
    if head[1] != 0 {
        return Err(refused());
    }
    let rest = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut length = [0];
            stream.read_exact(&mut length)?;
            usize::from(length[0])
        }
        _ => return Err(refused()),
    };
    // Its own address and port, which nobody needs.
    stream.read_exact(&mut vec![0; rest + 2])
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Stop(Mutex<(bool, Option<Arc<Poller>>)>);

    impl Guard for Stop {
        fn begins(&self, poller: &Arc<Poller>) -> bool {
            let mut own = self.0.lock().unwrap();
            own.1 = Some(poller.clone());
            !own.0
        }
        fn holds(&self, _: &Arc<TcpStream>) -> bool {
            !self.is_stopped()
        }
        fn is_stopped(&self) -> bool {
            self.0.lock().unwrap().0
        }
    }

    #[test]
    fn a_dead_address_does_not_hold_up_a_good_one() {
        let good = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        // Nobody has an address of this network, so it never answers.
        let silent = SocketAddr::from(([192, 0, 2, 1], 9));
        let start = Instant::now();
        let stream = race(&[silent, closed, good.local_addr().unwrap()], &Stop::default()).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), good.local_addr().unwrap());
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        let error = race(&[closed], &Stop::default()).unwrap_err();
        assert_eq!(words(&error), REFUSED);
        assert_eq!(words(&race(&[], &Stop::default()).unwrap_err()), NO_NAME);
    }

    #[test]
    fn a_connection_on_its_way_can_be_stopped() {
        let stop = Arc::new(Stop::default());
        let other = stop.clone();
        let thread = std::thread::spawn(move || {
            let start = Instant::now();
            // It has no route on some computers, and then it ends before the stop.
            let _ = race(&[SocketAddr::from(([192, 0, 2, 1], 9))], &*other);
            start.elapsed()
        });
        std::thread::sleep(Duration::from_millis(100));
        let poller = {
            let mut own = stop.0.lock().unwrap();
            own.0 = true;
            own.1.clone()
        };
        poller.unwrap().notify().unwrap();
        assert!(thread.join().unwrap() < Duration::from_secs(5));
        assert!(race(&[SocketAddr::from(([127, 0, 0, 1], 9))], &*stop).is_err());
    }

    #[test]
    fn both_kinds_of_addresses_take_turns() {
        let [a, b, c, d] = ["[::1]:1", "[::2]:1", "1.1.1.1:1", "2.2.2.2:1"].map(|a| a.parse().unwrap());
        assert_eq!(in_turns(&[a, b, c, d]), [a, c, b, d]);
        assert_eq!(in_turns(&[c, a, b]), [c, a, b]);
        assert_eq!((authority("::1", 80), authority("a.b", 1)), ("[::1]:80".into(), "a.b:1".into()));
    }
}
