//! The files of `/proc/net` that programs of the command line read. Apps do not see them since Android 10.

use std::fmt::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use super::{Interface, SockAddr, Socket, as_socket};
use crate::Os;
use crate::abi::*;

/// `RTF_UP`: the way can be used.
const USABLE: u32 = 1;
/// States of `/proc/net/tcp`. A socket for datagrams that is connected to nobody is "closed".
const ESTABLISHED: u8 = 1;
const CLOSED: u8 = 7;
const LISTENS: u8 = 10;

/// Each line of these files has a fixed length, and the kernel fills it with spaces.
fn line(out: &mut String, text: &str, width: usize) {
    let _ = writeln!(out, "{text:<width$}");
}

/// The bytes of an address as the kernel prints them: words of 32 bits in the order of the processor.
fn words(octets: &[u8]) -> String {
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    octets.chunks_exact(4).map(|b| format!("{:08X}", word(b))).collect()
}

fn network_of(ip: Ipv4Addr, bits: u8) -> (Ipv4Addr, Ipv4Addr) {
    let mask = u32::MAX.checked_shl(32 - u32::from(bits.min(32))).unwrap_or(0);
    (Ipv4Addr::from(u32::from(ip) & mask), Ipv4Addr::from(mask))
}

/// `/proc/net/dev`. All traffic went over the first interface behind the loopback.
pub(crate) fn devices(os: &Os) -> String {
    let mut out = String::from(
        "Inter-|   Receive                                                |  Transmit\n \
         face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n",
    );
    let all = os.traffic();
    for Interface { name, index, .. } in os.interfaces() {
        let (received, packets_in, sent, packets_out) = match index {
            2 => (all.received, all.received_packets, all.sent, all.sent_packets),
            _ => (0, 0, 0, 0),
        };
        let _ = writeln!(
            out,
            "{name:>6}: {received:7} {packets_in:7} {0:4} {0:4} {0:4} {0:5} {0:10} {0:9} {sent:8} {packets_out:7} {0:4} {0:4} {0:4} {0:5} {0:7} {0:10}",
            0
        );
    }
    out
}

/// `/proc/net/if_inet6`.
pub(crate) fn addresses(os: &Os) -> String {
    /// `IFA_F_PERMANENT`.
    const STAYS: u8 = 0x80;
    let mut out = String::new();
    for Interface { name, index, addresses, .. } in os.interfaces() {
        for (ip, bits) in addresses {
            let IpAddr::V6(ip) = ip else { continue };
            let scope = match ip {
                _ if ip.is_loopback() => 0x10,
                _ if ip.is_unicast_link_local() => 0x20,
                _ => 0,
            };
            let digits: String = ip.octets().iter().map(|b| format!("{b:02x}")).collect();
            let _ = writeln!(out, "{digits} {index:02x} {bits:02x} {scope:02x} {STAYS:02x} {name:>8}");
        }
    }
    out
}

/// `/proc/net/route`: the networks next to the phone. Android keeps the way to all others in tables of their own.
pub(crate) fn routes(os: &Os) -> String {
    let mut out = String::new();
    line(
        &mut out,
        "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT",
        127,
    );
    for Interface { name, addresses, .. } in os.interfaces().into_iter().skip(1) {
        for (ip, bits) in addresses {
            let IpAddr::V4(ip) = ip else { continue };
            let (network, mask) = network_of(ip, bits);
            let (to, mask) = (words(&network.octets()), words(&mask.octets()));
            line(&mut out, &format!("{name}\t{to}\t00000000\t{USABLE:04X}\t0\t0\t0\t{mask}\t0\t0\t0"), 127);
        }
    }
    out
}

/// Which table of sockets somebody reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Table {
    pub is_tcp: bool,
    pub is_v6: bool,
}

impl Table {
    fn has(self, socket: &dyn Socket) -> bool {
        let kind = if self.is_tcp { SOCK_STREAM } else { SOCK_DGRAM };
        let domain = if self.is_v6 { AF_INET6 } else { AF_INET };
        socket.domain() == domain && socket.kind() == kind
    }

    fn end(self, at: SocketAddr) -> String {
        let address = match at.ip() {
            IpAddr::V4(ip) if self.is_v6 && ip.is_unspecified() => words(&[0; 16]),
            IpAddr::V4(ip) if self.is_v6 => words(&ip.to_ipv6_mapped().octets()),
            IpAddr::V4(ip) => words(&ip.octets()),
            IpAddr::V6(ip) => words(&ip.octets()),
        };
        format!("{address}:{:04X}", at.port())
    }
}

/// `/proc/net/tcp` and the three files beside it, for all processes that the reader may see.
pub(crate) fn sockets(os: &Os, table: Table) -> String {
    let (head, width) = match (table.is_tcp, table.is_v6) {
        (_, true) => (
            "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode",
            0,
        ),
        (true, false) => (
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode",
            149,
        ),
        (false, false) => (
            "   sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops",
            127,
        ),
    };
    let head =
        if table.is_v6 && !table.is_tcp { format!("{head} ref pointer drops") } else { head.to_owned() };
    let mut out = String::new();
    line(&mut out, &head, width);
    let nobody = |at: SocketAddr| SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), at.port());
    let (mut seen, mut number) = (Vec::new(), 0);
    let relatives = os.relatives();
    for process in relatives.iter().map(|os| &**os).chain([os]) {
        for (_, file) in process.fds.list() {
            let Ok(socket) = as_socket(&file) else { continue };
            let Ok(SockAddr::Inet(here)) = socket.local_address() else { continue };
            let inode = file.object.stat().map_or(0, |stat| stat.ino);
            // A socket without a port is in no table, and one with several descriptors is there once.
            if !table.has(socket) || here.port() == 0 || seen.contains(&inode) {
                continue;
            }
            seen.push(inode);
            let (there, state) = match socket.remote_address() {
                _ if socket.listening() => (nobody(SocketAddr::new(here.ip(), 0)), LISTENS),
                Ok(SockAddr::Inet(there)) => (there, ESTABLISHED),
                _ if table.is_tcp => continue,
                _ => (nobody(SocketAddr::new(here.ip(), 0)), CLOSED),
            };
            let (here, there, uid) = (table.end(here), table.end(there), process.identity.uid);
            let rest = format!(
                "{here} {there} {state:02X} 00000000:00000000 00:00000000 00000000 {uid:5}        0 {inode}"
            );
            let row = match table.is_tcp {
                true => format!("{number:4}: {rest} 1 0000000000000000 20 4 30 10 -1"),
                false => format!("{number:5}: {rest} 2 0000000000000000 0"),
            };
            line(&mut out, &row, width);
            number += 1;
        }
    }
    out
}
