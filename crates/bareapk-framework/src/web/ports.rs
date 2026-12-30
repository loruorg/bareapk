//! Servers of the app for its own pages. The browser runs on the computer, where the ports of the session do not exist. It
//! brings every connection for `localhost` here, and this side carries it into the session.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_os::abi::{AF_INET, AF_INET6, SHUT_RDWR, SOCK_CLOEXEC, SOCK_STREAM};
use bareapk_os::{Errno, Fd, Os};
use bareapk_vm::Vm;
use bareapk_web::browser::Loopback;
use bareapk_web::url::is_loopback;

const BLOCK: usize = 64 << 10;
/// Headers before the `Host` line are short, and most browsers write it first.
const LONGEST_HEAD: usize = 32 << 10;
/// With this byte an encrypted connection begins.
const HANDSHAKE: u8 = 0x16;

pub(super) struct Ports {
    vm: Weak<Vm>,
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
    pub fn new(vm: &Arc<Vm>) -> Arc<Self> {
        Arc::new(Self { vm: Arc::downgrade(vm), relay: OnceLock::new(), state: Arc::default() })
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
        let (vm, state) = (self.vm.clone(), self.state.clone());
        spawn("web-ports", move || {
            for stream in listener.incoming() {
                let Some(vm) = vm.upgrade().filter(|_| !state.has_ended.load(Ordering::Acquire)) else {
                    return;
                };
                let (Ok(stream), os, state) = (stream, vm.os().clone(), state.clone()) else { continue };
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
        self.vm.upgrade().is_some_and(|vm| vm.os().has_server(port))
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
    use super::*;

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
