//! Servers of the app for its own pages. The browser runs on the computer, where the ports of the session do not exist. It
//! brings every connection for `localhost` here, and this side carries it into the session.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_os::abi::{AF_INET, AF_INET6, SHUT_RDWR, SOCK_CLOEXEC, SOCK_STREAM};
use bareapk_os::{Errno, Fd, Os};
use bareapk_web::browser::Loopback;
use bareapk_web::url::is_loopback;

const BLOCK: usize = 64 << 10;
/// Headers before the `Host` line are short, and most browsers write it first.
const LONGEST_HEAD: usize = 32 << 10;
/// With this byte an encrypted connection begins.
const HANDSHAKE: u8 = 0x16;

pub(super) struct Ports {
    os: Weak<Os>,
    relay: OnceLock<Option<u16>>,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    has_ended: AtomicBool,
    /// The port for the next encrypted connection, which does not say it itself.
    secure: AtomicU16,
}

impl Ports {
    pub fn new(os: &Arc<Os>) -> Arc<Self> {
        Arc::new(Self { os: Arc::downgrade(os), relay: OnceLock::new(), state: Arc::default() })
    }

    /// Ends the thread that waits for connections.
    pub fn close(&self) {
        self.state.has_ended.store(true, Ordering::Release);
        if let Some(Some(port)) = self.relay.get() {
            // It looks at the end when somebody comes.
            let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, *port));
        }
    }

    fn listen(&self) -> std::io::Result<u16> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let (os, state) = (self.os.clone(), self.state.clone());
        spawn("web-ports", move || {
            for stream in listener.incoming() {
                let Some(os) = os.upgrade().filter(|_| !state.has_ended.load(Ordering::Acquire)) else {
                    return;
                };
                let (Ok(stream), state) = (stream, state.clone()) else { continue };
                // Without a thread the connection ends, and the page sees an error.
                let _ = spawn("web-port", move || carry(&os, &state, stream));
            }
        })?;
        Ok(port)
    }
}

impl Loopback for Ports {
    fn relay(&self) -> Option<u16> {
        *self.relay.get_or_init(|| self.listen().ok())
    }

    fn is_open(&self, port: u16, is_secure: bool) -> bool {
        if is_secure {
            self.state.secure.store(port, Ordering::Release);
        }
        self.os.upgrade().is_some_and(|os| os.has_server(port))
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).stack_size(256 << 10).spawn(work).map(|_| ())
}

/// The port that a request is for, once its head says so. An error for a request that is not for the device.
fn port_of(head: &[u8]) -> Result<Option<u16>, ()> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split_inclusive("\r\n");
    let host = lines.find_map(|line| {
        let (name, value) = line.strip_suffix("\r\n")?.split_once(':')?;
        name.eq_ignore_ascii_case("host").then(|| value.trim().to_owned())
    });
    let Some(host) = host else {
        let is_over = text.contains("\r\n\r\n") || head.len() >= LONGEST_HEAD;
        return if is_over { Err(()) } else { Ok(None) };
    };
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.ends_with(']') => (name, port.parse().map_err(|_| ())?),
        _ => (host.as_str(), 80),
    };
    // Another program of the computer that finds this port has no business here.
    if is_loopback(name) { Ok(Some(port)) } else { Err(()) }
}

fn carry(os: &Arc<Os>, state: &State, mut stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    // The browser opens connections before it needs them, so only the first bytes may take long.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let (mut head, mut block) = (Vec::new(), vec![0; BLOCK]);
    let port = loop {
        let Ok(count @ 1..) = stream.read(&mut block) else { return };
        head.extend_from_slice(&block[..count]);
        if head[0] == HANDSHAKE {
            break state.secure.load(Ordering::Acquire);
        }
        match port_of(&head) {
            Ok(Some(port)) => break port,
            Ok(None) => {}
            Err(()) => return,
        }
    };
    let _ = stream.set_read_timeout(None);
    let Ok(socket) = connect(os, port) else { return };
    let (kernel, incoming) = (os.clone(), stream.try_clone());
    let to_app = move || {
        let Ok(mut incoming) = incoming else { return };
        let mut is_open = write_all(&kernel, socket, &head).is_ok();
        while is_open {
            let Ok(count @ 1..) = incoming.read(&mut block) else { break };
            is_open = write_all(&kernel, socket, &block[..count]).is_ok();
        }
        // Wakes the other direction. A browser that has gone reads nothing more.
        let _ = kernel.shutdown(socket, SHUT_RDWR);
    };
    match std::thread::Builder::new().name("web-port".into()).stack_size(256 << 10).spawn(to_app) {
        Ok(thread) => {
            let mut block = vec![0; BLOCK];
            while let Ok(count @ 1..) = os.read(socket, &mut block) {
                if stream.write_all(&block[..count]).is_err() {
                    break;
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
            let _ = thread.join();
        }
        Err(_) => drop(stream),
    }
    let _ = os.close(socket);
}

fn connect(os: &Os, port: u16) -> Result<Fd, Errno> {
    let mut result = Err(Errno::ECONNREFUSED);
    for (family, ip) in [(AF_INET, Ipv4Addr::LOCALHOST.into()), (AF_INET6, Ipv6Addr::LOCALHOST.into())] {
        let socket = os.socket(family, SOCK_STREAM | SOCK_CLOEXEC, 0)?;
        match os.connect(socket, &SocketAddr::new(ip, port).into()) {
            Ok(()) => return Ok(socket),
            Err(e) => {
                let _ = os.close(socket);
                result = Err(e);
            }
        }
    }
    result
}

fn write_all(os: &Os, socket: Fd, mut data: &[u8]) -> Result<(), Errno> {
    while !data.is_empty() {
        let count = os.write(socket, data)?;
        data = data.get(count..).ok_or(Errno::EIO)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bareapk_os::{OsConfig, SockAddr};

    use super::*;

    /// A server of the session that answers one request with the text of the request in capital letters.
    fn serve(os: &Arc<Os>) -> u16 {
        let socket = os.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        os.bind(socket, &SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into()).unwrap();
        os.listen(socket, 4).unwrap();
        let SockAddr::Inet(at) = os.getsockname(socket).unwrap() else { panic!("a port has an address") };
        let os = os.clone();
        std::thread::spawn(move || {
            let (one, _) = os.accept(socket, 0).unwrap();
            let mut block = [0; 1000];
            let count = os.read(one, &mut block).unwrap();
            write_all(&os, one, &block[..count].to_ascii_uppercase()).unwrap();
            os.close(one).unwrap();
            os.close(socket).unwrap();
        });
        at.port()
    }

    #[test]
    fn pages_reach_servers_of_the_session() {
        let os = Os::new(OsConfig::default()).unwrap();
        let ports = Ports::new(&os);
        let (port, relay) = (serve(&os), ports.relay().unwrap());
        assert!(ports.is_open(port, false));
        let ask = |host: &str| {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, relay)).unwrap();
            stream.write_all(format!("get / HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).unwrap();
            let mut text = String::new();
            // A connection that is refused can end with an error on some systems.
            let _ = stream.read_to_string(&mut text);
            text
        };
        assert_eq!(ask(&format!("other.test:{port}")), "");
        assert!(ask(&format!("localhost:{port}")).starts_with("GET / HTTP/1.1\r\n"));
        assert!(!ports.is_open(1, false));
        assert_eq!(ask("localhost:1"), "");
        ports.close();
    }

    #[test]
    fn requests_name_their_port() {
        assert_eq!(port_of(b"GET / HTTP/1.1\r\nAccept: */*\r\nHost: localhost:39768\r\n"), Ok(Some(39768)));
        assert_eq!(port_of(b"GET / HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n"), Ok(Some(80)));
        assert_eq!(port_of(b"GET / HTTP/1.1\r\nHost: [::1]:8080\r\n"), Ok(Some(8080)));
        assert_eq!(port_of(b"GET / HTTP/1.1\r\nHost: localh"), Ok(None));
        assert_eq!(port_of(b"GET / HTTP/1.1\r\nHost: own.test\r\n"), Err(()));
        assert_eq!(port_of(b"GET / HTTP/1.1\r\n\r\n"), Err(()));
    }
}
