//! Servers of the app that programs outside of the session reach. On a phone each server that listens on more than the
//! loopback address is open to the network. Here it also gets a port on the computer, by default on 127.0.0.1 only.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Weak};

use parking_lot::{Mutex, RwLock};

use super::NetworkPolicy;
use super::address::plain;
use super::host::HostSocket;
use super::sockets::{Domain, Protocol, Socket, Type};
use crate::Os;
use crate::abi::POLLIN;
use crate::wait::WaitQueue;

const WARN: u8 = 5;
/// Connections that wait on the computer. More wait inside of the session.
const WAITING: i32 = 128;

/// Who reaches the servers of the app that listen on more than the loopback address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenPorts {
    /// Only the app itself.
    Off,
    /// Programs on this computer, through 127.0.0.1.
    #[default]
    Computer,
    /// All computers in the network too, as on a phone.
    Network,
}

/// A server of the app and its port on the computer. The two are the same if the computer had it free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenPort {
    pub app: u16,
    pub computer: u16,
}

/// Hears of all open ports when one comes or goes.
pub type PortSink = Box<dyn Fn(Vec<OpenPort>) + Send + Sync>;

#[derive(Default)]
pub(crate) struct Doors {
    who: RwLock<OpenPorts>,
    open: Mutex<Vec<OpenPort>>,
    /// Its lock keeps the news in order. The other one is free then, so that the sink may ask for the ports.
    sink: Mutex<Option<PortSink>>,
}

impl Os {
    /// Says who may reach the servers of the app from now on. Those that are open stay so.
    pub fn set_open_ports(&self, who: OpenPorts) {
        *self.net.doors.who.write() = who;
    }

    /// The servers of the app that others reach now.
    pub fn open_ports(&self) -> Vec<OpenPort> {
        self.net.doors.open.lock().clone()
    }

    pub fn set_port_sink(&self, sink: PortSink) {
        *self.net.doors.sink.lock() = Some(sink);
    }

    fn change_doors(&self, change: impl FnOnce(&mut Vec<OpenPort>)) {
        let sink = self.net.doors.sink.lock();
        change(&mut self.net.doors.open.lock());
        if let Some(sink) = &*sink {
            sink(self.open_ports());
        }
    }
}

/// Who may reach a server at this address, if anybody but the app may.
fn who(os: &Os, at: SocketAddr) -> Option<OpenPorts> {
    let who = *os.net.doors.who.read();
    let is_shut = who == OpenPorts::Off || os.network_policy() == NetworkPolicy::Off || at.ip().is_loopback();
    (!is_shut).then_some(who)
}

/// If packets from other computers may come to this address without a question from the app.
pub(super) fn is_public(os: &Os, at: SocketAddr) -> bool {
    who(os, at) == Some(OpenPorts::Network) && os.network_policy() == NetworkPolicy::Host
}

fn socket(at: SocketAddr, only_v6: bool) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(at), Type::STREAM, Some(Protocol::TCP))?;
    if at.is_ipv6() {
        socket.set_only_v6(only_v6)?;
    }
    // A server that comes back gets its port at once. Other systems would share the port with a program that has it.
    #[cfg(target_os = "linux")]
    socket.set_reuse_address(true)?;
    socket.bind(&at.into())?;
    Ok(socket)
}

fn listen(at: SocketAddr, only_v6: bool) -> io::Result<Socket> {
    // Some systems give a port of 127.0.0.1 although another program has it on all addresses, or the other way round.
    if at.port() != 0 && at.is_ipv4() {
        let other = if at.ip().is_loopback() { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        socket(SocketAddr::new(other.into(), at.port()), false)?;
    }
    let socket = socket(at, only_v6)?;
    socket.listen(WAITING)?;
    Ok(socket)
}

/// A server that others reach.
pub(super) struct Door {
    host: Arc<HostSocket>,
    port: OpenPort,
    os: Weak<Os>,
}

impl Door {
    /// Opens a port on the computer for a server: its own one, or a free one if another program has that. None if nobody
    /// but the app may reach the server.
    pub fn open(os: &Os, at: SocketAddr, only_v6: bool, queue: &Arc<WaitQueue>) -> Option<Door> {
        let ip = match who(os, at)? {
            // The computer does not have the address that the app sees as its own.
            OpenPorts::Network if os.shown_address(at.is_ipv4()) == Some(at.ip()) => {
                if at.is_ipv4() {
                    Ipv4Addr::UNSPECIFIED.into()
                } else {
                    Ipv6Addr::UNSPECIFIED.into()
                }
            }
            OpenPorts::Network => at.ip(),
            _ => Ipv4Addr::LOCALHOST.into(),
        };
        let mut ways = vec![ip];
        if ip == IpAddr::V6(Ipv6Addr::UNSPECIFIED) && !only_v6 {
            // For a computer without IPv6.
            ways.push(Ipv4Addr::UNSPECIFIED.into());
        }
        let ways =
            [at.port(), 0].into_iter().flat_map(|port| ways.iter().map(move |ip| SocketAddr::new(*ip, port)));
        let mut last = io::Error::from(io::ErrorKind::AddrNotAvailable);
        let mut found = None;
        for way in ways {
            match listen(way, only_v6) {
                Ok(socket) => {
                    found = Some(socket);
                    break;
                }
                Err(e) => last = e,
            }
        }
        let opened = found.ok_or(last).and_then(|socket| {
            let own = socket.local_addr()?.as_socket().ok_or(io::ErrorKind::AddrNotAvailable)?;
            Ok((HostSocket::new(os, socket, queue.clone())?, own.port()))
        });
        match opened {
            Ok((host, computer)) => {
                let port = OpenPort { app: at.port(), computer };
                os.change_doors(|all| all.push(port));
                Some(Door { host, port, os: os.me.clone() })
            }
            Err(e) => {
                let text = format!("only the app reaches its server on port {}: {e}", at.port());
                os.log_line(WARN, "BareAPK", &text);
                None
            }
        }
    }

    /// The next connection from outside and where it comes from. None if there is none now.
    pub fn accept(&self) -> io::Result<Option<(Socket, SocketAddr)>> {
        match self.host.socket.accept() {
            Ok((socket, from)) => Ok(from.as_socket().map(|from| (socket, plain(from)))),
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock => {
                    self.host.blocked(POLLIN);
                    Ok(None)
                }
                // The other side has given up already.
                io::ErrorKind::Interrupted
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::ConnectionReset => {
                    self.host.watch(POLLIN);
                    Ok(None)
                }
                _ => Err(e),
            },
        }
    }

    pub fn is_ready(&self) -> bool {
        self.host.poll() & POLLIN != 0
    }

    pub fn watch(&self, events: u32) {
        self.host.watch(events & POLLIN);
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        let Some(os) = self.os.upgrade() else { return };
        os.change_doors(|all| {
            if let Some(at) = all.iter().position(|port| *port == self.port) {
                all.remove(at);
            }
        });
    }
}
