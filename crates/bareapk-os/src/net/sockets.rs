//! Sockets of the host. On the web there is a file with the same names in the place of this one.

pub(super) use polling::{Event, Events, Poller};
pub(super) use socket2::{Domain, InterfaceIndexOrAddress, Protocol, SockRef, Socket, TcpKeepalive, Type};
