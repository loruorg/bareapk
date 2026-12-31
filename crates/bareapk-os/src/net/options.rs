//! Socket options: which exist, their defaults, and what was set.

use std::collections::BTreeMap;
use std::time::Duration;

use parking_lot::Mutex;

use super::sockets::{InterfaceIndexOrAddress, SockRef, TcpKeepalive};
use crate::abi::*;
use crate::errno::{Errno, Result};

#[derive(Default)]
pub(crate) struct Options {
    set: Mutex<BTreeMap<(i32, i32), Vec<u8>>>,
}

/// Kinds of values.
enum Shape {
    Int,
    Bytes(usize),
    /// Any length.
    Text,
}

fn shape(level: i32, name: i32) -> Option<Shape> {
    use Shape::*;
    Some(match (level, name) {
        (SOL_SOCKET, SO_LINGER) => Bytes(8),
        (SOL_SOCKET, SO_RCVTIMEO | SO_SNDTIMEO) => Bytes(16),
        (SOL_SOCKET, SO_BINDTODEVICE | SO_PEERSEC) => Text,
        (
            SOL_SOCKET,
            SO_DEBUG..=SO_PRIORITY | SO_REUSEPORT | SO_PASSCRED | SO_RCVLOWAT | SO_SNDLOWAT | SO_TIMESTAMP,
        ) => Int,
        (SOL_SOCKET, SO_MARK) => Int,
        (
            IPPROTO_IP,
            IP_TOS | IP_TTL | IP_PKTINFO | IP_MTU_DISCOVER | IP_RECVERR | IP_RECVTTL | IP_RECVTOS,
        ) => Int,
        (IPPROTO_IP, IP_MULTICAST_TTL | IP_MULTICAST_LOOP | IP_MULTICAST_ALL) => Int,
        (IPPROTO_IP, IP_MULTICAST_IF) => Text,
        (IPPROTO_IP, IP_ADD_MEMBERSHIP | IP_DROP_MEMBERSHIP) => Bytes(8),
        (IPPROTO_IPV6, IPV6_JOIN_GROUP | IPV6_LEAVE_GROUP) => Bytes(20),
        (IPPROTO_IP | IPPROTO_IPV6, MCAST_JOIN_GROUP | MCAST_LEAVE_GROUP) => Bytes(136),
        (
            IPPROTO_IPV6,
            IPV6_UNICAST_HOPS..=IPV6_MULTICAST_LOOP | IPV6_MTU_DISCOVER | IPV6_RECVERR | IPV6_V6ONLY,
        ) => Int,
        (IPPROTO_IPV6, IPV6_RECVPKTINFO | IPV6_RECVHOPLIMIT | IPV6_RECVTCLASS | IPV6_TCLASS) => Int,
        (IPPROTO_TCP, TCP_CONGESTION | TCP_INFO) => Text,
        (IPPROTO_TCP, TCP_NODELAY..=TCP_USER_TIMEOUT) => Int,
        _ => return None,
    })
}

/// The number in an option value. Guests may give one byte for some of them.
fn int(value: &[u8]) -> i32 {
    match value {
        [a, b, c, d, ..] => i32::from_le_bytes([*a, *b, *c, *d]),
        [a, ..] => *a as i32,
        [] => 0,
    }
}

/// Checks an option before it is set.
pub(crate) fn check(level: i32, name: i32, value: &[u8]) -> Result<()> {
    match shape(level, name).ok_or(Errno::ENOPROTOOPT)? {
        Shape::Int if value.is_empty() => Err(Errno::EINVAL),
        Shape::Bytes(n) if value.len() < n => Err(Errno::EINVAL),
        _ => match (level, name) {
            (SOL_SOCKET, SO_TYPE | SO_ERROR) => Err(Errno::ENOPROTOOPT),
            (SOL_SOCKET, SO_MARK | SO_BINDTODEVICE | SO_DEBUG) => Err(Errno::EPERM),
            _ => Ok(()),
        },
    }
}

impl Options {
    pub fn set(&self, level: i32, name: i32, value: &[u8]) {
        let value = match (level, name) {
            // Linux keeps twice the size, for its own bookkeeping, and shows that.
            (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => {
                int(value).clamp(1024, 212_992 * 4).saturating_mul(2).to_le_bytes().to_vec()
            }
            _ => value.to_vec(),
        };
        self.set.lock().insert((level, name), value);
    }

    pub fn flag(&self, level: i32, name: i32) -> bool {
        self.set.lock().get(&(level, name)).is_some_and(|v| int(v) != 0)
    }

    /// All that was set, to give it to a host socket that is made later.
    pub fn all(&self) -> Vec<(i32, i32, Vec<u8>)> {
        self.set.lock().iter().map(|((l, n), v)| (*l, *n, v.clone())).collect()
    }

    pub fn copy_from(&self, other: &Options) {
        *self.set.lock() = other.set.lock().clone();
    }

    /// True if a close does not wait for anything: `SO_LINGER` with a time of zero.
    pub fn cuts_off(&self) -> bool {
        self.set
            .lock()
            .get(&(SOL_SOCKET, SO_LINGER))
            .is_some_and(|v| int(v) != 0 && v.get(4..8) == Some(&[0; 4][..]))
    }

    pub fn timeout(&self, name: i32) -> Option<Duration> {
        let set = self.set.lock();
        let v = set.get(&(SOL_SOCKET, name))?;
        let part =
            |at: usize| v.get(at..at + 8).and_then(|b| b.try_into().ok()).map_or(0, i64::from_le_bytes);
        let (sec, usec) = (part(0).max(0) as u64, part(8).max(0) as u64);
        Some(Duration::from_secs(sec) + Duration::from_micros(usec)).filter(|d| !d.is_zero())
    }

    pub fn get(&self, level: i32, name: i32, domain: i32, kind: i32) -> Result<Vec<u8>> {
        if let Some(v) = self.set.lock().get(&(level, name)) {
            return Ok(if v.len() == 1 { int(v).to_le_bytes().to_vec() } else { v.clone() });
        }
        let shape = shape(level, name).ok_or(Errno::ENOPROTOOPT)?;
        let default = match (level, name) {
            (SOL_SOCKET, SO_SNDBUF) if domain == AF_UNIX => 212_992,
            (SOL_SOCKET, SO_RCVBUF) if domain == AF_UNIX => 212_992,
            (SOL_SOCKET, SO_SNDBUF) => {
                if kind == SOCK_STREAM {
                    16_384
                } else {
                    212_992
                }
            }
            (SOL_SOCKET, SO_RCVBUF) => {
                if kind == SOCK_STREAM {
                    131_072
                } else {
                    212_992
                }
            }
            (SOL_SOCKET, SO_RCVLOWAT | SO_SNDLOWAT) => 1,
            (IPPROTO_IP, IP_TTL) | (IPPROTO_IPV6, IPV6_UNICAST_HOPS) => 64,
            (IPPROTO_IP, IP_MULTICAST_TTL | IP_MULTICAST_LOOP | IP_MULTICAST_ALL) => 1,
            (IPPROTO_IPV6, IPV6_MULTICAST_HOPS | IPV6_MULTICAST_LOOP) => 1,
            (IPPROTO_IP, IP_MTU_DISCOVER) | (IPPROTO_IPV6, IPV6_MTU_DISCOVER) => 1,
            (IPPROTO_TCP, TCP_MAXSEG) => 1448,
            (IPPROTO_TCP, TCP_KEEPIDLE) => 7200,
            (IPPROTO_TCP, TCP_KEEPINTVL) => 75,
            (IPPROTO_TCP, TCP_KEEPCNT) => 9,
            (IPPROTO_TCP, TCP_SYNCNT) => 6,
            (IPPROTO_TCP, TCP_QUICKACK) => 1,
            _ => 0,
        };
        Ok(match (level, name, shape) {
            (IPPROTO_TCP, TCP_CONGESTION, _) => b"cubic\0".to_vec(),
            // State 1 (established) and zeros for all counters.
            (IPPROTO_TCP, TCP_INFO, _) => {
                let mut v = vec![0; 232];
                v[0] = 1;
                v
            }
            (SOL_SOCKET, SO_PEERSEC, _) => b"u:r:untrusted_app:s0:c512,c768\0".to_vec(),
            (.., Shape::Int) => i32::to_le_bytes(default).to_vec(),
            (.., Shape::Bytes(n)) => vec![0; n],
            (.., Shape::Text) => vec![0; 4],
        })
    }
}

/// Gives an option to a socket of the host. Options without an effect there are kept in [`Options`] only.
pub(crate) fn apply(socket: &SockRef<'_>, level: i32, name: i32, value: &[u8], domain: i32) -> Result<()> {
    let n = int(value);
    let on = n != 0;
    let secs = || Duration::from_secs(n.max(1) as u64);
    let v4 = |at: usize| std::net::Ipv4Addr::new(value[at], value[at + 1], value[at + 2], value[at + 3]);
    let result = match (level, name) {
        (SOL_SOCKET, SO_BROADCAST) => socket.set_broadcast(on),
        (SOL_SOCKET, SO_KEEPALIVE) => socket.set_keepalive(on),
        (SOL_SOCKET, SO_SNDBUF) => socket.set_send_buffer_size(n.max(1024) as usize),
        (SOL_SOCKET, SO_RCVBUF) => socket.set_recv_buffer_size(n.max(1024) as usize),
        (SOL_SOCKET, SO_LINGER) => {
            let time = i32::from_le_bytes([value[4], value[5], value[6], value[7]]);
            socket.set_linger(on.then(|| Duration::from_secs(time.max(0) as u64)))
        }
        (IPPROTO_TCP, TCP_NODELAY) => socket.set_tcp_nodelay(on),
        (IPPROTO_TCP, TCP_KEEPIDLE) => {
            socket.set_tcp_keepalive(&TcpKeepalive::new().with_time(secs()))
        }
        (IPPROTO_TCP, TCP_KEEPINTVL) => {
            socket.set_tcp_keepalive(&TcpKeepalive::new().with_interval(secs()))
        }
        (IPPROTO_IP, IP_TTL) if domain == AF_INET => socket.set_ttl_v4(n as u32),
        (IPPROTO_IPV6, IPV6_UNICAST_HOPS) if n > 0 => socket.set_unicast_hops_v6(n as u32),
        (IPPROTO_IP, IP_MULTICAST_TTL) if domain == AF_INET => socket.set_multicast_ttl_v4(n as u32),
        (IPPROTO_IP, IP_MULTICAST_LOOP) if domain == AF_INET => socket.set_multicast_loop_v4(on),
        (IPPROTO_IPV6, IPV6_MULTICAST_HOPS) if n >= 0 => socket.set_multicast_hops_v6(n as u32),
        (IPPROTO_IPV6, IPV6_MULTICAST_LOOP) => socket.set_multicast_loop_v6(on),
        (IPPROTO_IP, IP_ADD_MEMBERSHIP) if domain == AF_INET => {
            socket.join_multicast_v4_n(&v4(0), &InterfaceIndexOrAddress::Address(v4(4)))
        }
        (IPPROTO_IP, IP_DROP_MEMBERSHIP) if domain == AF_INET => {
            socket.leave_multicast_v4_n(&v4(0), &InterfaceIndexOrAddress::Address(v4(4)))
        }
        (IPPROTO_IPV6, IPV6_JOIN_GROUP | IPV6_LEAVE_GROUP) => {
            let ip: [u8; 16] = value[..16].try_into().map_err(|_| Errno::EINVAL)?;
            // Interface numbers of the guest are not those of the host. Zero lets the host choose.
            if name == IPV6_JOIN_GROUP {
                socket.join_multicast_v6(&ip.into(), 0)
            } else {
                socket.leave_multicast_v6(&ip.into(), 0)
            }
        }
        _ => Ok(()),
    };
    Ok(result?)
}
