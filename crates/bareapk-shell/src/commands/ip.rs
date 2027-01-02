//! `ip`: links, addresses and routes. An app may not ask for them, as on a phone.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use bareapk_os::net::{read_ip, write_ip};
use bareapk_os::{FIRST_APP, Interface};

use super::network::{BROADCAST, LOOPBACK, POINT_TO_POINT, flags, for_all, hardware, mask};
use crate::io::Done;
use crate::run::Env;

const USAGE: &str = "Usage: ip [ OPTIONS ] { address | link | route } [ show ] [ dev NAME ]\n       \
                     ip [ OPTIONS ] route { show [ table all ] | get ADDRESS }\n       \
                     OPTIONS := { -4 | -6 | -f[amily] { inet | inet6 } | -o[neline] | -br[ief] }";
const FOR_EVER: &str = "       valid_lft forever preferred_lft forever";

/// What the options say of the output.
#[derive(Clone, Copy, Default)]
struct Form {
    /// Only IPv4 (4) or only IPv6 (6).
    family: Option<u8>,
    is_one_line: bool,
    is_brief: bool,
}

impl Form {
    fn shows(self, ip: IpAddr) -> bool {
        self.family.is_none_or(|family| (family == 4) == ip.is_ipv4())
    }

    /// What is between the lines of one thing.
    fn line_end(self) -> char {
        if self.is_one_line { '\\' } else { '\n' }
    }
}

/// If a word is the start of a name, as `a` and `addr` are for `address`.
fn is_short_for(word: &str, name: &str) -> bool {
    !word.is_empty() && name.starts_with(word)
}

pub(super) fn ip(env: &mut Env, arguments: &[String]) -> Done {
    let (mut form, mut words) = (Form::default(), arguments.iter().map(String::as_str).peekable());
    while let Some(option) = words.next_if(|word| word.starts_with('-')) {
        match option.trim_start_matches('-') {
            "4" => form.family = Some(4),
            "6" => form.family = Some(6),
            "o" | "oneline" => form.is_one_line = true,
            "br" | "brief" => form.is_brief = true,
            "f" | "family" => match words.next() {
                Some("inet") => form.family = Some(4),
                Some("inet6") => form.family = Some(6),
                _ => return env.fail(255, USAGE),
            },
            "s" | "stats" | "d" | "details" | "c" | "color" | "N" => {}
            _ => return env.fail(255, format!("Option \"{option}\" is unknown, try \"ip -help\".")),
        }
    }
    let (Some(object), rest) = (words.next(), words.collect::<Vec<_>>()) else {
        return env.fail(255, USAGE);
    };
    if env.user.uid >= FIRST_APP {
        return env.fail(1, "Cannot bind netlink socket: Permission denied");
    }
    let is_change = rest.first().is_some_and(|word| {
        ["add", "append", "change", "delete", "flush", "replace", "set"]
            .iter()
            .any(|name| is_short_for(word, name))
    });
    let is_known = ["address", "link", "route"].into_iter().find(|name| is_short_for(object, name));
    match is_known {
        Some(_) if is_change => env.fail(2, "RTNETLINK answers: Operation not permitted"),
        Some("route") if rest.first() == Some(&"get") => one_way(env, form, rest.get(1).copied()),
        Some("route") => routes(env, form, &rest),
        Some(name) => interfaces(env, form, name == "link", &rest),
        None => env.fail(1, format!("ip: this device has no \"{object}\", only address, link and route")),
    }
}

/// The name of an interface behind `show` and `dev`.
fn device<'a>(words: &[&'a str]) -> Option<&'a str> {
    let mut words = words.iter().copied().skip_while(|word| is_short_for(word, "show") || *word == "list");
    match words.next()? {
        "dev" => words.next(),
        "up" | "scope" | "table" | "to" => None,
        name => Some(name),
    }
}

fn state(interface: &Interface) -> &'static str {
    // A loopback and a tunnel do not say if there is a cable.
    if interface.flags & BROADCAST != 0 { "UP" } else { "UNKNOWN" }
}

fn interfaces(env: &Env, form: Form, is_link: bool, words: &[&str]) -> Done {
    let (wanted, all) = (device(words), env.os().interfaces());
    if let Some(name) = wanted.filter(|name| !all.iter().any(|i| i.name == *name)) {
        return env.fail(1, format!("Device \"{name}\" does not exist."));
    }
    for interface in all.iter().filter(|i| wanted.is_none_or(|name| i.name == name)) {
        let addresses: Vec<_> = interface.addresses.iter().filter(|(ip, _)| form.shows(*ip)).collect();
        if form.family.is_some() && addresses.is_empty() {
            continue;
        }
        if form.is_brief {
            let rest: String = match is_link {
                true => format!("{} <{}> ", hardware_of(env, interface), marks(interface)),
                false => addresses.iter().map(|(ip, bits)| format!("{}/{bits} ", write_ip(*ip))).collect(),
            };
            env.print(format!("{:<16} {:<14} {rest}\n", interface.name, state(interface)))?;
            continue;
        }
        // With one line for each address, the interface has none of its own.
        if is_link || !form.is_one_line {
            env.print(link(env, form, interface, is_link) + "\n")?;
        }
        for (ip, bits) in addresses.iter().filter(|_| !is_link) {
            env.print(address(form, interface, *ip, *bits) + "\n")?;
        }
    }
    Ok(0)
}

/// Its flags in the order of `ip`, with that of the cable.
fn marks(interface: &Interface) -> String {
    const ORDER: [&str; 5] = ["LOOPBACK", "BROADCAST", "POINTOPOINT", "MULTICAST", "NOARP"];
    let has = |name: &str| flags(interface.flags).any(|flag| flag == name);
    let mut all: Vec<&str> = ORDER.into_iter().filter(|name| has(name)).collect();
    all.extend(["UP", "LOWER_UP"]);
    all.join(",")
}

fn hardware_of(env: &Env, interface: &Interface) -> String {
    if interface.flags & LOOPBACK != 0 { "00:00:00:00:00:00".to_owned() } else { hardware(env) }
}

fn link(env: &Env, form: Form, interface: &Interface, is_link: bool) -> String {
    let Interface { name, index, mtu, flags, .. } = interface;
    let (queue, mode) =
        (if flags & BROADCAST != 0 { "mq" } else { "noqueue" }, if is_link { "mode DEFAULT " } else { "" });
    let mut out = format!(
        "{index}: {name}: <{}> mtu {mtu} qdisc {queue} state {} {mode}group default qlen 1000",
        marks(interface),
        state(interface)
    );
    if form.family.is_none() {
        let own = hardware_of(env, interface);
        out.push(form.line_end());
        out += &match flags {
            _ if flags & LOOPBACK != 0 => format!("    link/loopback {own} brd {own}"),
            _ if flags & BROADCAST != 0 => format!("    link/ether {own} brd ff:ff:ff:ff:ff:ff"),
            _ if flags & POINT_TO_POINT != 0 => "    link/none ".to_owned(),
            // The number of the kind that a modem has.
            _ => "    link/[519] ".to_owned(),
        };
    }
    out
}

fn address(form: Form, interface: &Interface, ip: IpAddr, bits: u8) -> String {
    let (name, shown) = (&interface.name, write_ip(ip));
    let start = if form.is_one_line { format!("{}: {name}", interface.index) } else { String::new() };
    let text = match ip {
        IpAddr::V4(v4) if interface.flags & BROADCAST != 0 => {
            format!("inet {shown}/{bits} brd {} scope global {name}", for_all(v4, bits))
        }
        IpAddr::V4(v4) => {
            format!("inet {shown}/{bits} scope {} {name}", if v4.is_loopback() { "host" } else { "global" })
        }
        IpAddr::V6(v6) => {
            let scope = match v6 {
                _ if v6.is_loopback() => "host",
                _ if v6.is_unicast_link_local() => "link",
                _ => "global",
            };
            format!("inet6 {shown}/{bits} scope {scope} ")
        }
    };
    format!("{start}    {text}{}{FOR_EVER}", form.line_end())
}

/// The first address of a network.
fn network_of(ip: IpAddr, bits: u8) -> IpAddr {
    match ip {
        IpAddr::V4(ip) => Ipv4Addr::from(u32::from(ip) & u32::from(mask(bits))).into(),
        IpAddr::V6(ip) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(bits.min(128))).unwrap_or(0);
            Ipv6Addr::from(u128::from(ip) & mask).into()
        }
    }
}

/// The networks that are next to the phone. Android keeps the way to all others in a table for each interface.
fn routes(env: &Env, form: Form, words: &[&str]) -> Done {
    let (wanted, family) = (device(words), form.family.unwrap_or(4));
    let table = words.iter().position(|word| is_short_for(word, "table")).and_then(|at| words.get(at + 1));
    let gateway = env.device.gateway().filter(|ip| ip.is_ipv4() == (family == 4));
    for interface in env.os().interfaces().iter().skip(1) {
        let name = &interface.name;
        if wanted.is_some_and(|wanted| wanted != name) {
            continue;
        }
        let mut out = String::new();
        let is_first = interface.index == 2;
        if let Some(gateway) =
            gateway.filter(|_| is_first && table.is_some_and(|t| *t == "all" || *t == name))
        {
            let place = if table == Some(&"all") { format!("table {name} ") } else { String::new() };
            out += &format!("default via {} dev {name} {place}proto static \n", write_ip(gateway));
        }
        for (ip, bits) in interface.addresses.iter().filter(|(ip, _)| ip.is_ipv4() == (family == 4)) {
            if table.is_some_and(|table| !["all", "main"].contains(table)) {
                break;
            }
            let (near, own) = (write_ip(network_of(*ip, *bits)), write_ip(*ip));
            out += &match ip {
                IpAddr::V4(_) => format!("{near}/{bits} dev {name} proto kernel scope link src {own} \n"),
                IpAddr::V6(_) => format!("{near}/{bits} dev {name} proto kernel metric 256 pref medium\n"),
            };
        }
        env.print(out)?;
    }
    Ok(0)
}

/// `ip route get ADDRESS`: the way to one address.
fn one_way(env: &Env, form: Form, to: Option<&str>) -> Done {
    let Some(to) = to else { return env.fail(255, "need at least a destination address") };
    let Some(ip) = read_ip(to).filter(|ip| form.shows(*ip)) else {
        return env.fail(1, format!("Error: any valid prefix is expected rather than \"{to}\"."));
    };
    let (to, uid) = (write_ip(ip), env.user.uid);
    if ip.is_loopback() {
        env.print(format!("local {to} dev lo src {to} uid {uid} \n    cache <local> \n"))?;
        return Ok(0);
    }
    let all = env.os().interfaces();
    let mut ends =
        all.iter().skip(1).flat_map(|i| i.addresses.iter().map(move |(own, bits)| (i, *own, *bits)));
    let ends: Vec<_> = ends.by_ref().filter(|(_, own, _)| own.is_ipv4() == ip.is_ipv4()).collect();
    let near = ends.iter().find(|(_, own, bits)| network_of(*own, *bits) == network_of(ip, *bits));
    let Some((interface, own, _)) = near.or(ends.first()) else {
        return env.fail(2, "RTNETLINK answers: Network is unreachable");
    };
    let (name, own) = (&interface.name, write_ip(*own));
    let gateway = env.device.gateway().filter(|gateway| gateway.is_ipv4() == ip.is_ipv4());
    let way = match gateway {
        _ if near.is_some() => format!("dev {name}"),
        Some(gateway) => format!("via {} dev {name} table {name}", write_ip(gateway)),
        None => format!("dev {name} table {name}"),
    };
    env.print(format!("{to} {way} src {own} uid {uid} \n    cache \n"))?;
    Ok(0)
}
