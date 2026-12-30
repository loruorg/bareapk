//! Socket addresses, typed and as the bytes that guests use.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};

use crate::abi::*;
use crate::errno::{Errno, Result};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum UnixAddr {
    Unnamed,
    /// A path of the guest.
    Path(Vec<u8>),
    /// A name that is no file. The bytes do not have the zero at the start.
    Abstract(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SockAddr {
    /// `AF_UNSPEC`: ends the connection of a datagram socket.
    Unspecified,
    Inet(SocketAddr),
    Unix(UnixAddr),
    /// The number of the other side, where 0 is the kernel, and groups of messages.
    Netlink {
        port: u32,
        groups: u32,
    },
}

/// Longest path in `struct sockaddr_un`.
const UNIX_PATH_MAX: usize = 108;

impl From<SocketAddr> for SockAddr {
    fn from(a: SocketAddr) -> SockAddr {
        SockAddr::Inet(a)
    }
}

impl SockAddr {
    pub fn unix_path(path: impl AsRef<[u8]>) -> SockAddr {
        SockAddr::Unix(UnixAddr::Path(path.as_ref().to_vec()))
    }

    pub fn unix_abstract(name: impl AsRef<[u8]>) -> SockAddr {
        SockAddr::Unix(UnixAddr::Abstract(name.as_ref().to_vec()))
    }

    /// Reads a `struct sockaddr` of the guest.
    pub fn from_bytes(b: &[u8]) -> Result<SockAddr> {
        let family =
            i32::from(u16::from_le_bytes(b.get(..2).and_then(|f| f.try_into().ok()).ok_or(Errno::EINVAL)?));
        let port = |b: &[u8]| u16::from_be_bytes([b[2], b[3]]);
        match family {
            AF_UNSPEC => Ok(SockAddr::Unspecified),
            AF_INET if b.len() >= 8 => {
                Ok(SocketAddr::new(Ipv4Addr::new(b[4], b[5], b[6], b[7]).into(), port(b)).into())
            }
            AF_INET6 if b.len() >= 24 => {
                let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
                let ip: [u8; 16] = b[8..24].try_into().map_err(|_| Errno::EINVAL)?;
                let scope = if b.len() >= 28 { word(24) } else { 0 };
                Ok(SocketAddr::V6(SocketAddrV6::new(ip.into(), port(b), word(4), scope)).into())
            }
            AF_UNIX => {
                let name = &b[2..];
                if name.len() > UNIX_PATH_MAX {
                    return Err(Errno::EINVAL);
                }
                Ok(SockAddr::Unix(match name.first() {
                    None => UnixAddr::Unnamed,
                    Some(0) => UnixAddr::Abstract(name[1..].to_vec()),
                    Some(_) => UnixAddr::Path(name.split(|&c| c == 0).next().unwrap_or(name).to_vec()),
                }))
            }
            AF_NETLINK if b.len() >= 12 => {
                let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
                Ok(SockAddr::Netlink { port: word(4), groups: word(8) })
            }
            AF_INET | AF_INET6 | AF_NETLINK => Err(Errno::EINVAL),
            _ => Err(Errno::EAFNOSUPPORT),
        }
    }

    /// The `struct sockaddr` of the guest.
    pub fn to_bytes(&self) -> Vec<u8> {
        let head = |family: i32| (family as u16).to_le_bytes().to_vec();
        match self {
            SockAddr::Unspecified => head(AF_UNSPEC),
            SockAddr::Inet(SocketAddr::V4(a)) => {
                let mut b = head(AF_INET);
                b.extend(a.port().to_be_bytes());
                b.extend(a.ip().octets());
                b.extend([0; 8]);
                b
            }
            SockAddr::Inet(SocketAddr::V6(a)) => {
                let mut b = head(AF_INET6);
                b.extend(a.port().to_be_bytes());
                b.extend(a.flowinfo().to_le_bytes());
                b.extend(a.ip().octets());
                b.extend(a.scope_id().to_le_bytes());
                b
            }
            SockAddr::Netlink { port, groups } => {
                let mut b = head(AF_NETLINK);
                b.extend([0; 2]);
                b.extend(port.to_le_bytes());
                b.extend(groups.to_le_bytes());
                b
            }
            SockAddr::Unix(u) => {
                let mut b = head(AF_UNIX);
                match u {
                    UnixAddr::Unnamed => {}
                    UnixAddr::Path(p) => {
                        b.extend(p);
                        b.push(0);
                    }
                    UnixAddr::Abstract(n) => {
                        b.push(0);
                        b.extend(n);
                    }
                }
                b
            }
        }
    }
}

/// `::ffff:1.2.3.4` means the IPv4 address in it.
pub(crate) fn plain(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(a.ip().to_canonical(), a.port())
}

/// An address as a socket of this family shows it.
pub(crate) fn shown(a: SocketAddr, domain: i32) -> SocketAddr {
    match a {
        SocketAddr::V4(v4) if domain == AF_INET6 => {
            let ip = if v4.ip().is_unspecified() { Ipv6Addr::UNSPECIFIED } else { v4.ip().to_ipv6_mapped() };
            SocketAddr::new(ip.into(), v4.port())
        }
        a => a,
    }
}

pub(crate) fn unspecified(domain: i32) -> SocketAddr {
    let ip: IpAddr =
        if domain == AF_INET6 { Ipv6Addr::UNSPECIFIED.into() } else { Ipv4Addr::UNSPECIFIED.into() };
    SocketAddr::new(ip, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_back() {
        for a in ["1.2.3.4:80", "[2001:db8::1]:443", "[fe80::1%3]:9"] {
            let a = SockAddr::Inet(a.parse().unwrap());
            assert_eq!(SockAddr::from_bytes(&a.to_bytes()).unwrap(), a);
        }
        assert_eq!(SockAddr::Inet("1.2.3.4:80".parse().unwrap()).to_bytes().len(), 16);
        for a in
            [SockAddr::unix_path("/a/b"), SockAddr::unix_abstract("x\0y"), SockAddr::Unix(UnixAddr::Unnamed)]
        {
            assert_eq!(SockAddr::from_bytes(&a.to_bytes()).unwrap(), a);
        }
        assert_eq!(SockAddr::from_bytes(&[2, 0, 1]), Err(Errno::EINVAL));
        assert_eq!(SockAddr::from_bytes(&[99, 0, 0, 0]), Err(Errno::EAFNOSUPPORT));
    }
}
