//! Servers of the app that other computers reach. On a phone each server that listens on all addresses, or on the one of the
//! Wi-Fi, is open to the network. Here such a server also gets its port on the computer.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use socket2::{Domain, Protocol, Socket, Type};

use super::NetworkPolicy;
use super::address::plain;
use super::host::HostSocket;
use crate::Os;
use crate::abi::POLLIN;
use crate::wait::WaitQueue;

const WARN: u8 = 5;
/// Connections that wait on the computer. More wait inside of the session.
const WAITING: i32 = 128;

pub(super) struct Door(Arc<HostSocket>);

/// If other computers may reach what listens at this address.
pub(super) fn is_open(os: &Os, at: SocketAddr) -> bool {
    os.network_policy() == NetworkPolicy::Host && !at.ip().is_loopback()
}

fn listen(at: SocketAddr, only_v6: bool) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(at), Type::STREAM, Some(Protocol::TCP))?;
    if at.is_ipv6() {
        socket.set_only_v6(only_v6)?;
    }
    // On Windows this option would share the port with a program that has it already.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&at.into())?;
    socket.listen(WAITING)?;
    Ok(socket)
}

impl Door {
    /// Opens the port of a server on the computer. If another program has the port, only the app itself reaches the server.
    pub fn open(os: &Os, at: SocketAddr, only_v6: bool, queue: &Arc<WaitQueue>) -> Option<Door> {
        let mut found = listen(at, only_v6);
        if found.is_err() && at.is_ipv6() && !only_v6 && at.ip().is_unspecified() {
            // The computer has no IPv6.
            found = listen(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), at.port()), false);
        }
        let host = found.map_err(Into::into).and_then(|socket| HostSocket::new(os, socket, queue.clone()));
        match host {
            Ok(host) => Some(Door(host)),
            Err(e) => {
                let port = at.port();
                let text = format!("no other computer reaches the server on port {port}: {e}");
                os.log_line(WARN, "BareAPK", &text);
                None
            }
        }
    }

    /// The next connection from outside and where it comes from. None if there is none now.
    pub fn accept(&self) -> io::Result<Option<(Socket, SocketAddr)>> {
        match self.0.socket.accept() {
            Ok((socket, from)) => Ok(from.as_socket().map(|from| (socket, plain(from)))),
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock => {
                    self.0.blocked(POLLIN);
                    Ok(None)
                }
                // The other side has given up already.
                io::ErrorKind::Interrupted
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::ConnectionReset => {
                    self.0.watch(POLLIN);
                    Ok(None)
                }
                _ => Err(e),
            },
        }
    }

    pub fn is_ready(&self) -> bool {
        self.0.poll() & POLLIN != 0
    }

    pub fn watch(&self, events: u32) {
        self.0.watch(events & POLLIN);
    }
}
