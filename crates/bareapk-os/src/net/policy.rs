//! Which network a session may use.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::{Mutex, RwLock};

use super::address::plain;
use crate::Os;
use crate::abi::*;
use crate::config::SHELL;
use crate::errno::{Errno, Result};

/// Where traffic goes that leaves the session. Loopback traffic stays inside in every case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NetworkPolicy {
    /// No network. Connections fail with `ENETUNREACH` and names are not found.
    Off,
    /// The network of the host.
    #[default]
    Host,
    /// TCP goes through a proxy, which also looks up the names. Nothing else leaves the session.
    Proxy(Proxy),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyKind {
    /// HTTP with `CONNECT`.
    Http,
    Socks5,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub user: Option<(String, String)>,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let login = if self.user.is_some() { " with login" } else { "" };
        write!(f, "{:?} {}:{}{login}", self.kind, self.host, self.port)
    }
}

/// Why a name has no address. The numbers are those of `getaddrinfo` in bionic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    TryAgain = 2,
    NoData = 7,
    NoName = 8,
}

/// Names that a proxy looks up get addresses from 198.18.0.0/15, a range that no network uses.
#[derive(Default)]
struct Invented {
    by_name: HashMap<String, Ipv4Addr>,
    by_address: HashMap<Ipv4Addr, String>,
}

const FIRST: u32 = 0xc612_0001;
const COUNT: u32 = (1 << 17) - 2;

#[derive(Default)]
pub(crate) struct PolicyState {
    policy: RwLock<NetworkPolicy>,
    /// The kernel gives no internet socket to an app without the permission for the network.
    pub forbidden: AtomicBool,
    /// Held while something leaves the session, so that a change waits for it and nothing follows the change.
    pub gate: RwLock<()>,
    invented: Mutex<Invented>,
}

/// How to reach an address.
pub(crate) enum Route {
    Direct(SocketAddr),
    Proxy(Proxy, Target),
}

#[derive(Clone, Debug)]
pub(crate) enum Target {
    Name(String, u16),
    Address(SocketAddr),
}

impl PolicyState {
    pub fn route(&self, to: SocketAddr) -> Result<Route> {
        let to = plain(to);
        match &*self.policy.read() {
            NetworkPolicy::Off => Err(Errno::ENETUNREACH),
            NetworkPolicy::Host => Ok(Route::Direct(to)),
            NetworkPolicy::Proxy(p) => {
                let name = match to.ip() {
                    IpAddr::V4(ip) => self.invented.lock().by_address.get(&ip).cloned(),
                    IpAddr::V6(_) => None,
                };
                Ok(Route::Proxy(p.clone(), name.map_or(Target::Address(to), |n| Target::Name(n, to.port()))))
            }
        }
    }
}

/// The name that the `hosts` file of a phone has for `::1`.
const LOOPBACK_6: &str = "ip6-localhost";

/// The name of an address, from the two lines of the `hosts` file of a phone. A session asks no server for a name.
pub fn name_of(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(Ipv4Addr::LOCALHOST) => Some("localhost"),
        IpAddr::V6(Ipv6Addr::LOCALHOST) => Some(LOOPBACK_6),
        _ => None,
    }
}

impl Os {
    pub fn network_policy(&self) -> NetworkPolicy {
        self.net.policy.policy.read().clone()
    }

    /// Changes the network of the session. Open connections end with `ECONNABORTED`, as on a phone. When this returns, nothing
    /// goes the old way any more.
    pub fn set_network_policy(&self, policy: NetworkPolicy) {
        let _nobody = self.net.policy.gate.write();
        {
            let mut own = self.net.policy.policy.write();
            if *own == policy {
                return;
            }
            *own = policy;
        }
        self.net.outsides.cut();
    }

    /// Refuses internet sockets from now on, or allows them again.
    pub fn forbid_internet(&self, forbidden: bool) {
        self.net.policy.forbidden.store(forbidden, Ordering::Relaxed);
    }

    /// If the caller gets no internet socket. The app's permission does not count for programs of the command line, which have
    /// another user.
    pub fn is_internet_forbidden(&self) -> bool {
        self.net.policy.forbidden.load(Ordering::Relaxed) && ![0, SHELL].contains(&self.caller().uid)
    }

    /// Looks up a name. `family` is `AF_INET`, `AF_INET6` or `AF_UNSPEC`. It blocks as long as the resolver of the host does.
    pub fn resolve(&self, name: &str, family: i32) -> Result<Vec<IpAddr>, Lookup> {
        let wanted = |ip: &IpAddr| match family {
            AF_INET => ip.is_ipv4(),
            AF_INET6 => ip.is_ipv6(),
            _ => true,
        };
        let some = |all: Vec<IpAddr>| {
            let all: Vec<IpAddr> = all.into_iter().filter(wanted).collect();
            if all.is_empty() { Err(Lookup::NoData) } else { Ok(all) }
        };
        if let Some(ip) = super::text::read_ip(name) {
            return some(vec![ip]);
        }
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() || name.len() > 253 || name.contains(|c: char| c.is_whitespace() || c == '\0') {
            return Err(Lookup::NoName);
        }
        if name == "localhost" {
            return some(vec![Ipv4Addr::LOCALHOST.into()]);
        }
        if name.ends_with(".localhost") {
            return some(vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]);
        }
        if name == LOOPBACK_6 {
            return some(vec![Ipv6Addr::LOCALHOST.into()]);
        }
        match self.network_policy() {
            _ if self.is_internet_forbidden() => Err(Lookup::NoData),
            NetworkPolicy::Off => Err(Lookup::NoData),
            NetworkPolicy::Host => {
                let found = (name.as_str(), 0u16).to_socket_addrs().map_err(|_| Lookup::NoData)?;
                let mut all: Vec<IpAddr> = vec![];
                for a in found {
                    if !all.contains(&a.ip()) {
                        all.push(a.ip());
                    }
                }
                some(all)
            }
            NetworkPolicy::Proxy(_) => {
                let mut i = self.net.policy.invented.lock();
                if let Some(ip) = i.by_name.get(&name) {
                    return some(vec![(*ip).into()]);
                }
                let next = i.by_name.len() as u32;
                if next >= COUNT {
                    return Err(Lookup::TryAgain);
                }
                let ip = Ipv4Addr::from(FIRST + next);
                i.by_name.insert(name.clone(), ip);
                i.by_address.insert(ip, name);
                some(vec![ip.into()])
            }
        }
    }
}

const CONNECT_TIME: Duration = Duration::from_secs(60);

/// Connects through a proxy, if that is still wanted when the proxy is there. It blocks, so it runs on a thread of its own.
pub(crate) fn connect_through(
    proxy: &Proxy,
    target: &Target,
    is_wanted: &dyn Fn() -> bool,
) -> Result<TcpStream> {
    let refused = Errno::ECONNREFUSED;
    let mut last = Errno::EHOSTUNREACH;
    let mut stream = None;
    for a in (proxy.host.as_str(), proxy.port).to_socket_addrs().map_err(|_| Errno::EHOSTUNREACH)? {
        match TcpStream::connect_timeout(&a, CONNECT_TIME) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = e.into(),
        }
    }
    let mut s = stream.filter(|_| is_wanted()).ok_or(last)?;
    s.set_read_timeout(Some(CONNECT_TIME))?;
    s.set_nodelay(true)?;
    match proxy.kind {
        ProxyKind::Http => {
            let to = match target {
                Target::Name(n, p) => format!("{n}:{p}"),
                Target::Address(a) => a.to_string(),
            };
            let mut request = format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n");
            if let Some((user, password)) = &proxy.user {
                request += &format!(
                    "Proxy-Authorization: Basic {}\r\n",
                    base64(format!("{user}:{password}").as_bytes())
                );
            }
            request += "\r\n";
            s.write_all(request.as_bytes())?;
            // One byte at a time, because what follows the empty line belongs to the guest.
            let mut answer = vec![];
            let mut b = [0];
            while !answer.ends_with(b"\r\n\r\n") {
                s.read_exact(&mut b)?;
                answer.push(b[0]);
                if answer.len() > 16_384 {
                    return Err(refused);
                }
            }
            let status = answer.split(|&c| c == b' ').nth(1);
            if status.is_none_or(|s| !s.starts_with(b"2")) {
                return Err(refused);
            }
        }
        ProxyKind::Socks5 => {
            let login = proxy.user.is_some();
            s.write_all(if login { &[5, 2, 0, 2] } else { &[5, 1, 0] })?;
            let mut two = [0; 2];
            s.read_exact(&mut two)?;
            match (two, &proxy.user) {
                ([5, 0], _) => {}
                ([5, 2], Some((user, password))) if user.len() < 256 && password.len() < 256 => {
                    let mut m = vec![1, user.len() as u8];
                    m.extend(user.as_bytes());
                    m.push(password.len() as u8);
                    m.extend(password.as_bytes());
                    s.write_all(&m)?;
                    s.read_exact(&mut two)?;
                    if two[1] != 0 {
                        return Err(refused);
                    }
                }
                _ => return Err(refused),
            }
            let mut m = vec![5, 1, 0];
            let port = match target {
                Target::Name(n, p) => {
                    m.extend([3, n.len() as u8]);
                    m.extend(n.as_bytes());
                    *p
                }
                Target::Address(a) => {
                    match a.ip() {
                        IpAddr::V4(ip) => {
                            m.push(1);
                            m.extend(ip.octets());
                        }
                        IpAddr::V6(ip) => {
                            m.push(4);
                            m.extend(ip.octets());
                        }
                    }
                    a.port()
                }
            };
            m.extend(port.to_be_bytes());
            s.write_all(&m)?;
            let mut head = [0; 4];
            s.read_exact(&mut head)?;
            match head[1] {
                0 => {}
                3 => return Err(Errno::ENETUNREACH),
                4 => return Err(Errno::EHOSTUNREACH),
                _ => return Err(refused),
            }
            let rest = match head[3] {
                1 => 4,
                4 => 16,
                3 => {
                    let mut n = [0];
                    s.read_exact(&mut n)?;
                    n[0] as usize
                }
                _ => return Err(refused),
            };
            s.read_exact(&mut vec![0; rest + 2])?;
        }
    }
    s.set_read_timeout(None)?;
    Ok(s)
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            let digit = DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char;
            out.push(if i <= c.len() { digit } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_with_padding() {
        assert_eq!(super::base64(b"a:b"), "YTpi");
        assert_eq!(super::base64(b"user:pw"), "dXNlcjpwdw==");
        assert_eq!(super::base64(b"ab"), "YWI=");
    }
}
