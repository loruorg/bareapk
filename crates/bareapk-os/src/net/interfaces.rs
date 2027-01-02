//! The network interfaces that a session has: loopback, and Wi-Fi when it may use the network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::NetworkPolicy;
use crate::Os;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub index: u32,
    /// `IFF_*` bits.
    pub flags: u32,
    pub mtu: u32,
    /// Addresses with the length of their network part.
    pub addresses: Vec<(IpAddr, u8)>,
}

/// The connection that programs see in place of that of the computer. What is absent comes from the computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Connection {
    /// Such as `wlan0`.
    pub name: Option<String>,
    /// Addresses with the length of their network part.
    pub addresses: Option<Vec<(IpAddr, u8)>>,
    /// There is a second interface for a tunnel.
    pub has_tunnel: bool,
}

/// The address of a session behind a proxy. That of the computer is nobody's business there.
const BEHIND_PROXY: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 232, 2));

const UP: u32 = 1;
const BROADCAST: u32 = 2;
const LOOPBACK: u32 = 8;
const RUNNING: u32 = 0x40;
const MULTICAST: u32 = 0x1000;
const POINT_TO_POINT: u32 = 0x10;
const NO_ARP: u32 = 0x80;

/// The address that a tunnel usually gives to a phone.
const IN_TUNNEL: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 8, 0, 2));

/// The host address that packets to the internet come from. Nothing is sent to find it.
fn outgoing(v6: bool) -> Option<IpAddr> {
    let (any, far) = if v6 { ("[::]:0", "[2001:db8::1]:9") } else { ("0.0.0.0:0", "192.0.2.1:9") };
    let s = UdpSocket::bind(any).ok()?;
    s.connect(far).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
}

/// The last answer, because the address of a computer rarely changes.
pub(crate) type Known = Mutex<Option<(Instant, Vec<IpAddr>)>>;

impl Os {
    /// Changes what programs see of the connection. Where packets go stays with the [policy](Os::set_network_policy).
    pub fn show_connection(&self, connection: Connection) {
        *self.net.shown.write() = connection;
    }

    /// The own address for a connection that leaves from one of the computer. `None` when programs see that one.
    pub(super) fn shown_address(&self, is_v4: bool) -> Option<IpAddr> {
        let shown = self.net.shown.read();
        let all = shown.addresses.as_ref()?;
        all.iter().map(|(ip, _)| *ip).find(|ip| ip.is_ipv4() == is_v4)
    }

    pub fn interfaces(&self) -> Vec<Interface> {
        let mut all = vec![Interface {
            name: "lo".to_owned(),
            index: 1,
            flags: UP | LOOPBACK | RUNNING,
            mtu: 65536,
            addresses: vec![(Ipv4Addr::LOCALHOST.into(), 8), (Ipv6Addr::LOCALHOST.into(), 128)],
        }];
        let shown = self.net.shown.read().clone();
        let addresses: Vec<(IpAddr, u8)> = match self.network_policy() {
            NetworkPolicy::Off => return all,
            _ if shown.addresses.is_some() => shown.addresses.unwrap_or_default(),
            NetworkPolicy::Proxy(_) => vec![(BEHIND_PROXY, 24)],
            NetworkPolicy::Host => {
                let mut known = self.net.known.lock();
                let fresh = known.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(5));
                let ips = match fresh {
                    Some((_, ips)) => ips.clone(),
                    None => {
                        let ips: Vec<IpAddr> =
                            [outgoing(false), outgoing(true)].into_iter().flatten().collect();
                        *known = Some((Instant::now(), ips.clone()));
                        ips
                    }
                };
                ips.into_iter().map(|ip| (ip, if ip.is_ipv4() { 24 } else { 64 })).collect()
            }
        };
        if !addresses.is_empty() {
            let name = shown.name.unwrap_or_else(|| "wlan0".to_owned());
            // A mobile network has no neighbors.
            let is_mobile = name.starts_with("rmnet");
            let flags = if is_mobile { UP | RUNNING | NO_ARP } else { UP | BROADCAST | RUNNING | MULTICAST };
            all.push(Interface { name, index: 2, flags, mtu: 1500, addresses });
        }
        if shown.has_tunnel {
            all.push(Interface {
                name: "tun0".to_owned(),
                index: 3,
                flags: UP | POINT_TO_POINT | RUNNING | NO_ARP | MULTICAST,
                mtu: 1400,
                addresses: vec![(IN_TUNNEL, 24)],
            });
        }
        all
    }
}
