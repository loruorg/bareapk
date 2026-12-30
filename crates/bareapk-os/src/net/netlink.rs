//! Questions about the network interfaces, as `getifaddrs` asks them: a netlink socket, and the requests of `ioctl`.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr};

use parking_lot::Mutex;

use super::options::Options;
use super::{Incoming, Interface, Outgoing, SockAddr, Socket, Wait};
use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::file::{FileObject, Io, Stat, anon_stat};
use crate::wait::{Attempt, WaitQueue};

const ROUTE: i32 = 0;
/// Types of messages.
const ERROR: u16 = 2;
const DONE: u16 = 3;
const NEW_ADDRESS: u16 = 20;
const NEW_LINK: u16 = 16;
const GET_LINK: u16 = 18;
const GET_ADDRESS: u16 = 22;
/// More messages follow.
const MULTI: u16 = 2;
/// Bytes of the header of a message: length, type, flags, sequence, port.
const HEAD: usize = 16;

pub(crate) struct NetlinkSocket {
    kind: i32,
    options: Options,
    ino: u64,
    port: Mutex<u32>,
    inbox: Mutex<VecDeque<Vec<u8>>>,
    queue: WaitQueue,
}

fn message(kind: u16, flags: u16, sequence: u32, port: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEAD + body.len());
    out.extend(((HEAD + body.len()) as u32).to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend(flags.to_le_bytes());
    out.extend(sequence.to_le_bytes());
    out.extend(port.to_le_bytes());
    out.extend_from_slice(body);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// An attribute: length, type, bytes.
fn attribute(kind: u16, value: &[u8], out: &mut Vec<u8>) {
    out.extend(((4 + value.len()) as u16).to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend_from_slice(value);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn octets(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(a) => a.octets().to_vec(),
        IpAddr::V6(a) => a.octets().to_vec(),
    }
}

fn mask(bits: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - bits.min(32) as u32).unwrap_or(0))
}

fn broadcast(ip: Ipv4Addr, bits: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(ip) | !u32::from(mask(bits)))
}

/// One `RTM_NEWLINK` for each interface, without the address of the hardware.
fn links(all: &[Interface], sequence: u32, port: u32) -> Vec<u8> {
    let mut out = vec![];
    for i in all {
        let hardware: u16 = if i.index == 1 { 772 } else { 1 };
        let mut body = vec![0, 0];
        body.extend(hardware.to_le_bytes());
        body.extend([i.index, i.flags, u32::MAX].iter().flat_map(|n| n.to_le_bytes()));
        attribute(3, &[i.name.as_bytes(), &[0]].concat(), &mut body);
        attribute(4, &i.mtu.to_le_bytes(), &mut body);
        out.extend(message(NEW_LINK, MULTI, sequence, port, &body));
    }
    out.extend(message(DONE, MULTI, sequence, port, &[0; 4]));
    out
}

/// One `RTM_NEWADDR` for each address.
fn addresses(all: &[Interface], sequence: u32, port: u32) -> Vec<u8> {
    let mut out = vec![];
    for i in all {
        for (ip, bits) in &i.addresses {
            let (family, scope) =
                (if ip.is_ipv4() { AF_INET } else { AF_INET6 }, if i.index == 1 { 254 } else { 0 });
            // The address stays as long as the interface.
            let mut body = vec![family as u8, *bits, 0x80, scope];
            body.extend(i.index.to_le_bytes());
            attribute(1, &octets(*ip), &mut body);
            if let IpAddr::V4(v4) = ip {
                attribute(2, &v4.octets(), &mut body);
                if i.index != 1 {
                    attribute(4, &broadcast(*v4, *bits).octets(), &mut body);
                }
                attribute(3, &[i.name.as_bytes(), &[0]].concat(), &mut body);
            }
            out.extend(message(NEW_ADDRESS, MULTI, sequence, port, &body));
        }
    }
    out.extend(message(DONE, MULTI, sequence, port, &[0; 4]));
    out
}

impl NetlinkSocket {
    pub fn new(kind: i32, protocol: i32) -> Result<NetlinkSocket> {
        if !matches!(kind, SOCK_RAW | SOCK_DGRAM) {
            return Err(Errno::ESOCKTNOSUPPORT);
        }
        // Android lets apps use no other kind.
        if protocol != ROUTE {
            return Err(Errno::EACCES);
        }
        let (options, ino) = (Options::default(), Os::socket_inode());
        Ok(NetlinkSocket {
            kind,
            options,
            ino,
            port: Mutex::new(0),
            inbox: Mutex::default(),
            queue: WaitQueue::default(),
        })
    }

    fn answer(&self, os: &Os, request: &[u8]) -> Result<()> {
        let word = |at: usize| request.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let (Some(kinds), Some(sequence)) = (word(4), word(8)) else { return Err(Errno::EINVAL) };
        let port = *self.port.lock();
        let answer = match kinds as u16 {
            GET_ADDRESS => addresses(&os.interfaces(), sequence, port),
            // Old apps may look at the interfaces, and the old C library of 32-bit apps does.
            GET_LINK if os.is_small() => links(&os.interfaces(), sequence, port),
            // New ones must not, because the answer has the addresses of the hardware.
            GET_LINK => return Err(Errno::EACCES),
            _ => {
                let code = (-Errno::EPERM.raw()).to_le_bytes();
                let head = request.get(..HEAD).unwrap_or(&[0; HEAD]);
                message(ERROR, 0, sequence, port, &[&code, head].concat())
            }
        };
        self.inbox.lock().push_back(answer);
        self.queue.notify();
        Ok(())
    }
}

impl Socket for NetlinkSocket {
    fn domain(&self) -> i32 {
        AF_NETLINK
    }

    fn kind(&self) -> i32 {
        self.kind
    }

    fn protocol(&self) -> i32 {
        ROUTE
    }

    fn options(&self) -> &Options {
        &self.options
    }

    fn bind(&self, _os: &Os, _at: &SockAddr) -> Result<()> {
        // Android does not let apps listen to changes.
        Err(Errno::EACCES)
    }

    fn listen(&self, _os: &Os, _backlog: i32) -> Result<()> {
        Err(Errno::EOPNOTSUPP)
    }

    fn accept(&self, _os: &Os, _wait: Wait) -> Result<Box<dyn FileObject>> {
        Err(Errno::EOPNOTSUPP)
    }

    fn connect(&self, os: &Os, to: &SockAddr, _wait: Wait) -> Result<()> {
        if !matches!(to, SockAddr::Netlink { .. }) {
            return Err(Errno::EINVAL);
        }
        *self.port.lock() = os.getpid() as u32;
        Ok(())
    }

    fn local_address(&self) -> Result<SockAddr> {
        Ok(SockAddr::Netlink { port: *self.port.lock(), groups: 0 })
    }

    fn remote_address(&self) -> Result<SockAddr> {
        Ok(SockAddr::Netlink { port: 0, groups: 0 })
    }

    fn send(&self, os: &Os, message: Outgoing<'_>, _wait: Wait) -> Result<usize> {
        {
            let mut port = self.port.lock();
            if *port == 0 {
                *port = os.getpid() as u32;
            }
        }
        self.answer(os, message.bytes)?;
        Ok(message.bytes.len())
    }

    fn receive(&self, os: &Os, buf: &mut [u8], flags: i32, wait: Wait) -> Result<Incoming> {
        super::local::run(os, &self.queue, wait, || {
            let mut inbox = self.inbox.lock();
            let Some(m) = inbox.front_mut() else { return Attempt::Again(None) };
            // A long answer comes in parts, each with whole messages.
            let mut end = 0;
            while end + 4 <= m.len() {
                let len = u32::from_le_bytes([m[end], m[end + 1], m[end + 2], m[end + 3]]) as usize;
                let next = end + len.max(HEAD).next_multiple_of(4);
                if next > buf.len() && end > 0 {
                    break;
                }
                end = next.min(m.len());
            }
            let len = end.min(buf.len());
            buf[..len].copy_from_slice(&m[..len]);
            let out = if end > buf.len() { MSG_TRUNC } else { 0 };
            if flags & MSG_PEEK == 0 {
                m.drain(..end);
                if m.is_empty() {
                    inbox.pop_front();
                }
            }
            let from = Some(SockAddr::Netlink { port: 0, groups: 0 });
            let len = if flags & MSG_TRUNC != 0 { end } else { len };
            Attempt::Done(Ok(Incoming { len, from, rights: vec![], credentials: false, flags: out }))
        })
    }

    fn shutdown(&self, _how: i32) -> Result<()> {
        Err(Errno::EOPNOTSUPP)
    }

    fn take_error(&self) -> Option<Errno> {
        None
    }

    fn listening(&self) -> bool {
        false
    }
}

impl FileObject for NetlinkSocket {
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
        let ready = if self.inbox.lock().is_empty() { 0 } else { POLLIN | POLLRDNORM };
        ready | POLLOUT | POLLWRNORM
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.queue)
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        let unread = self.inbox.lock().front().map_or(0, Vec::len);
        super::socket_ioctl(io.os, unread, request, data)
    }
}

/// Bytes of `struct ifreq`: the name, and then what the request is about.
pub const REQUEST: usize = 40;

/// The requests about one interface. `None` for other requests.
pub(crate) fn interface_ioctl(os: &Os, request: u32, data: &mut [u8]) -> Option<Result<()>> {
    if !matches!(request, 0x8910 | 0x8913 | 0x8915 | 0x8919 | 0x891b | 0x8921 | 0x8927 | 0x8933) {
        return None;
    }
    let Some(data) = data.get_mut(..REQUEST) else { return Some(Err(Errno::EFAULT)) };
    let all = os.interfaces();
    let (name, value) = data.split_at_mut(16);
    if request == 0x8910 {
        let index = u32::from_le_bytes([value[0], value[1], value[2], value[3]]);
        let Some(i) = all.iter().find(|i| i.index == index) else { return Some(Err(Errno::ENODEV)) };
        name.fill(0);
        name[..i.name.len()].copy_from_slice(i.name.as_bytes());
        return Some(Ok(()));
    }
    let wanted = name.split(|b| *b == 0).next().unwrap_or_default();
    let Some(i) = all.iter().find(|i| i.name.as_bytes() == wanted) else { return Some(Err(Errno::ENODEV)) };
    let v4 = i.addresses.iter().find_map(|(ip, bits)| match ip {
        IpAddr::V4(a) => Some((*a, *bits)),
        IpAddr::V6(_) => None,
    });
    let mut address = |ip: Ipv4Addr| {
        value[..16].fill(0);
        value[..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
        value[4..8].copy_from_slice(&ip.octets());
        Ok(())
    };
    Some(match (request, v4) {
        (0x8913, _) => {
            value[..2].copy_from_slice(&(i.flags as u16).to_le_bytes());
            Ok(())
        }
        (0x8921, _) => {
            value[..4].copy_from_slice(&i.mtu.to_le_bytes());
            Ok(())
        }
        (0x8933, _) => {
            value[..4].copy_from_slice(&i.index.to_le_bytes());
            Ok(())
        }
        (0x8927, _) => Err(Errno::EACCES),
        (_, None) => Err(Errno::EADDRNOTAVAIL),
        (0x8915, Some((ip, _))) => address(ip),
        (0x8919, Some((ip, bits))) => address(broadcast(ip, bits)),
        (_, Some((_, bits))) => address(mask(bits)),
    })
}
