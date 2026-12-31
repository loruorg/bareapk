//! A browser gives a program no sockets. Each try to make one fails as on a phone without a network, so no value of
//! [`Socket`] exists, and its methods are only there for the code that all systems share.
//! Some of the names are only for callers that other systems have.

#![allow(dead_code)]

use std::io;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream};
use std::ops::Deref;
use std::time::Duration;

use crate::errno::Errno;

pub enum Socket {}

macro_rules! methods {
    ($($name:ident($($arg:ident: $t:ty),*) -> $r:ty;)*) => {
        impl Socket {
            $(pub fn $name(&self, $($arg: $t),*) -> io::Result<$r> { match *self {} })*
        }
    };
}

methods! {
    accept() -> (Socket, SockAddr);
    bind(_at: &SockAddr) -> ();
    connect(_to: &SockAddr) -> ();
    join_multicast_v4_n(_group: &Ipv4Addr, _by: &InterfaceIndexOrAddress) -> ();
    join_multicast_v6(_group: &Ipv6Addr, _by: u32) -> ();
    leave_multicast_v4_n(_group: &Ipv4Addr, _by: &InterfaceIndexOrAddress) -> ();
    leave_multicast_v6(_group: &Ipv6Addr, _by: u32) -> ();
    listen(_waiting: i32) -> ();
    local_addr() -> SockAddr;
    peek(_to: &mut [MaybeUninit<u8>]) -> usize;
    peek_from(_to: &mut [MaybeUninit<u8>]) -> (usize, SockAddr);
    peer_addr() -> SockAddr;
    recv_from(_to: &mut [MaybeUninit<u8>]) -> (usize, SockAddr);
    send(_bytes: &[u8]) -> usize;
    send_to(_bytes: &[u8], _to: &SockAddr) -> usize;
    set_broadcast(_on: bool) -> ();
    set_keepalive(_on: bool) -> ();
    set_linger(_time: Option<Duration>) -> ();
    set_multicast_hops_v6(_hops: u32) -> ();
    set_multicast_loop_v4(_on: bool) -> ();
    set_multicast_loop_v6(_on: bool) -> ();
    set_multicast_ttl_v4(_ttl: u32) -> ();
    set_nonblocking(_on: bool) -> ();
    set_only_v6(_on: bool) -> ();
    set_recv_buffer_size(_bytes: usize) -> ();
    set_reuse_address(_on: bool) -> ();
    set_send_buffer_size(_bytes: usize) -> ();
    set_tcp_keepalive(_how: &TcpKeepalive) -> ();
    set_tcp_nodelay(_on: bool) -> ();
    set_ttl_v4(_ttl: u32) -> ();
    set_unicast_hops_v6(_hops: u32) -> ();
    shutdown(_how: Shutdown) -> ();
    take_error() -> Option<io::Error>;
}

impl Socket {
    pub fn new(_: Domain, _: Type, _: Option<Protocol>) -> io::Result<Socket> {
        Err(Errno::ENETUNREACH.into())
    }
}

impl From<TcpStream> for Socket {
    fn from(_: TcpStream) -> Socket {
        unreachable!("the target cannot open a connection")
    }
}

pub struct SockRef<'a>(&'a Socket);

impl<'a> From<&'a Socket> for SockRef<'a> {
    fn from(socket: &'a Socket) -> SockRef<'a> {
        SockRef(socket)
    }
}

impl Deref for SockRef<'_> {
    type Target = Socket;

    fn deref(&self) -> &Socket {
        self.0
    }
}

pub struct SockAddr(SocketAddr);

impl From<SocketAddr> for SockAddr {
    fn from(at: SocketAddr) -> SockAddr {
        SockAddr(at)
    }
}

impl SockAddr {
    pub fn as_socket(&self) -> Option<SocketAddr> {
        Some(self.0)
    }

    pub fn is_ipv6(&self) -> bool {
        self.0.is_ipv6()
    }
}

pub struct Domain;

impl Domain {
    pub const IPV4: Domain = Domain;
    pub const IPV6: Domain = Domain;

    pub fn for_address(_: SocketAddr) -> Domain {
        Domain
    }
}

pub struct Type;

impl Type {
    pub const STREAM: Type = Type;
    pub const DGRAM: Type = Type;
}

pub struct Protocol;

impl Protocol {
    pub const TCP: Protocol = Protocol;
    pub const UDP: Protocol = Protocol;
}

pub enum InterfaceIndexOrAddress {
    Address(#[allow(dead_code)] Ipv4Addr),
}

pub struct TcpKeepalive(PhantomData<Duration>);

impl TcpKeepalive {
    pub fn new() -> TcpKeepalive {
        TcpKeepalive(PhantomData)
    }

    pub fn with_time(self, _: Duration) -> TcpKeepalive {
        self
    }

    pub fn with_interval(self, _: Duration) -> TcpKeepalive {
        self
    }
}
