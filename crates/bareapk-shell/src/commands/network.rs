//! `ifconfig` and `netstat`, which read `/proc/net`. An app gets "Permission denied" there, as on a phone.

use std::fmt::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use bareapk_os::Interface;
use bareapk_os::net::write_ip;

use crate::io::{Done, Stop};
use crate::options::Options;
use crate::run::Env;

/// The address that apps read in place of that of the hardware.
pub(super) const HIDDEN: &str = "02:00:00:00:00:00";
/// `IFF_*` in the order of their bits.
const FLAGS: [&str; 16] = [
    "UP",
    "BROADCAST",
    "DEBUG",
    "LOOPBACK",
    "POINTOPOINT",
    "NOTRAILERS",
    "RUNNING",
    "NOARP",
    "PROMISC",
    "ALLMULTI",
    "MASTER",
    "SLAVE",
    "MULTICAST",
    "PORTSEL",
    "AUTOMEDIA",
    "DYNAMIC",
];
pub(super) const BROADCAST: u32 = 1 << 1;
pub(super) const LOOPBACK: u32 = 1 << 3;
pub(super) const POINT_TO_POINT: u32 = 1 << 4;

/// The names of the flags that are set.
pub(super) fn flags(bits: u32) -> impl Iterator<Item = &'static str> {
    FLAGS.iter().enumerate().filter(move |(at, _)| bits & 1 << at != 0).map(|(_, name)| *name)
}

pub(super) fn mask(bits: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - u32::from(bits.min(32))).unwrap_or(0))
}

/// The address for all in a network.
pub(super) fn for_all(ip: Ipv4Addr, bits: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(ip) | !u32::from(mask(bits)))
}

/// The address of the hardware behind an interface.
pub(super) fn hardware(env: &Env) -> String {
    env.device.hardware_address().unwrap_or_else(|| HIDDEN.to_owned())
}

/// The text of a file, or the end of the command with the reason.
pub(super) fn read(env: &Env, command: &str, path: &str) -> Result<String, Stop> {
    let text = env.open(path).map(|input| input.all());
    match text {
        Ok(Ok(text)) => Ok(String::from_utf8_lossy(&text).into_owned()),
        Ok(Err(e)) => Err(stop(env, command, path, &e)),
        Err(e) => Err(stop(env, command, path, e.message())),
    }
}

fn stop(env: &Env, command: &str, path: &str, why: impl std::fmt::Display) -> Stop {
    env.complain(format!("{command}: {path}: {why}"));
    Stop::Exit(1)
}

pub(super) fn ifconfig(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "ifconfig", arguments, "aS", &[])?;
    if options.rest.len() > 1 {
        return env.fail(1, format!("ifconfig: ioctl {}: Operation not permitted", options.rest[0]));
    }
    let counted = read(env, "ifconfig", "/proc/net/dev")?;
    let all = env.os().interfaces();
    let wanted = options.rest.first();
    if let Some(name) = wanted.filter(|name| !all.iter().any(|i| i.name == **name)) {
        return env.fail(1, format!("ifconfig: {name}: No such device"));
    }
    for interface in all.iter().filter(|i| wanted.is_none_or(|name| i.name == *name)) {
        let counts = counted
            .lines()
            .find_map(|line| line.trim_start().strip_prefix(&interface.name)?.strip_prefix(':'));
        let counts: Vec<&str> = counts.unwrap_or_default().split_whitespace().collect();
        env.print(if options.has('S') { short(env, interface) } else { long(env, interface, &counts) })?;
    }
    Ok(0)
}

fn scope(ip: Ipv6Addr) -> &'static str {
    match ip {
        _ if ip.is_loopback() => "Host",
        _ if ip.is_unicast_link_local() => "Link",
        _ => "Global",
    }
}

/// One line for an interface.
fn short(env: &Env, interface: &Interface) -> String {
    let is_loop = interface.flags & LOOPBACK != 0;
    let v4 = interface.addresses.iter().find_map(|(ip, bits)| match ip {
        IpAddr::V4(ip) => Some((*ip, *bits)),
        IpAddr::V6(_) => None,
    });
    let (ip, bits) = v4.unwrap_or((Ipv4Addr::UNSPECIFIED, 0));
    let hardware = if is_loop { "00:00:00:00:00:00".to_owned() } else { hardware(env) };
    let mut out = format!("{:<28} {hardware}", format!("{:<9} {ip}/{bits}", interface.name));
    for (ip, bits) in &interface.addresses {
        if let IpAddr::V6(ip) = ip {
            let _ = write!(out, " {ip}/{bits}@{}", &scope(*ip)[..1]);
        }
    }
    out + "\n"
}

/// The long form, with the numbers of `/proc/net/dev`.
fn long(env: &Env, interface: &Interface, counts: &[&str]) -> String {
    let Interface { name, flags: bits, mtu, addresses, .. } = interface;
    let has = |flag: u32| bits & flag != 0;
    let mut out = if has(LOOPBACK) {
        format!("{name:<9} Link encap:Local Loopback  \n")
    } else if has(BROADCAST) {
        format!("{name:<9} Link encap:Ethernet  HWaddr {}\n", hardware(env))
    } else {
        format!("{name:<9} Link encap:UNSPEC  \n")
    };
    for (ip, length) in addresses {
        let IpAddr::V4(ip) = ip else { continue };
        let _ = write!(out, "{:10}inet addr:{ip} ", "");
        if has(POINT_TO_POINT) {
            let _ = write!(out, " P-t-P:{ip} ");
        }
        if has(BROADCAST) {
            let _ = write!(out, " Bcast:{} ", for_all(*ip, *length));
        }
        let _ = writeln!(out, " Mask:{} ", mask(*length));
    }
    for (ip, length) in addresses {
        if let IpAddr::V6(ip) = ip {
            let _ = writeln!(
                out,
                "{:10}inet6 addr: {}/{length} Scope: {}",
                "",
                write_ip((*ip).into()),
                scope(*ip)
            );
        }
    }
    let names: String = flags(*bits).map(|name| format!("{name} ")).collect();
    let _ = writeln!(out, "{:10}{names} MTU:{mtu}  Metric:1", "");
    let at = |n: usize| counts.get(n).copied().unwrap_or("0");
    let _ = writeln!(
        out,
        "{:10}RX packets:{} errors:{} dropped:{} overruns:{} frame:{} ",
        "",
        at(1),
        at(2),
        at(3),
        at(4),
        at(5)
    );
    let _ = writeln!(
        out,
        "{:10}TX packets:{} errors:{} dropped:{} overruns:{} carrier:{} ",
        "",
        at(9),
        at(10),
        at(11),
        at(12),
        at(14)
    );
    let _ = writeln!(out, "{:10}collisions:{} txqueuelen:1000 ", "", at(13));
    let _ = writeln!(out, "{:10}RX bytes:{} TX bytes:{} \n", "", at(0), at(8));
    out
}

pub(super) fn netstat(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "netstat", arguments, "pWrxwutneal", &[])?;
    let has_kind = options.last_of("tuwx").is_some();
    let wants = |kind: char| options.has(kind) || !has_kind && !options.has('r');
    if options.has('r') {
        routes(env, &options)?;
    }
    let shown = match (options.has('a'), options.has('l')) {
        (true, _) => "servers and established",
        (false, true) => "only servers",
        _ => "w/o servers",
    };
    let width = if options.has('W') { 51 } else { 23 };
    if ['t', 'u', 'w'].into_iter().any(wants) {
        let mut head = format!(
            "Active Internet connections ({shown})\nProto Recv-Q Send-Q {:<width$} {:<width$} State      ",
            "Local Address", "Foreign Address"
        );
        for (option, title) in [('e', " User       Inode      "), ('p', " PID/Program Name")] {
            head += if options.has(option) { title } else { "" };
        }
        env.print(head + "\n")?;
        for (kind, names) in [('t', ["tcp", "tcp6"]), ('u', ["udp", "udp6"])] {
            for name in names.into_iter().filter(|_| wants(kind)) {
                sockets(env, &options, name, width)?;
            }
        }
    }
    if wants('x') {
        let who = if options.has('p') { "   PID/Program Name     " } else { "   " };
        env.print(format!(
            "Active UNIX domain sockets ({shown})\nProto RefCnt Flags       Type       State         I-Node{who}Path\n"
        ))?;
        named(env, &options)?;
    }
    Ok(0)
}

/// An end of a connection, as `/proc/net/tcp` has it: words of the address, and the port.
fn end(text: &str) -> Option<(IpAddr, u16)> {
    let (address, port) = text.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let mut octets = Vec::new();
    for at in (0..address.len()).step_by(8) {
        octets.extend(u32::from_str_radix(address.get(at..at + 8)?, 16).ok()?.to_le_bytes());
    }
    let ip: IpAddr = match octets.len() {
        4 => <[u8; 4]>::try_from(octets).ok()?.into(),
        _ => <[u8; 16]>::try_from(octets).ok()?.into(),
    };
    Some((ip, port))
}

fn sockets(env: &Env, options: &Options, name: &str, width: usize) -> Result<(), Stop> {
    const STATES: [&str; 12] = [
        "UNKNOWN",
        "ESTABLISHED",
        "SYN_SENT",
        "SYN_RECV",
        "FIN_WAIT1",
        "FIN_WAIT2",
        "TIME_WAIT",
        "CLOSE",
        "CLOSE_WAIT",
        "LAST_ACK",
        "LISTEN",
        "CLOSING",
    ];
    const LISTENS: usize = 10;
    let show = |(ip, port): (IpAddr, u16)| {
        // No name of a computer is asked for. That would be a question to the network for each line.
        let ip = if ip == IpAddr::V6(Ipv6Addr::UNSPECIFIED) { "[::]".to_owned() } else { write_ip(ip) };
        let port = if port == 0 { ":*".to_owned() } else { format!(":{port}") };
        let room = width.saturating_sub(port.len());
        format!("{}{port}", ip.get(..room).unwrap_or(&ip))
    };
    let text = read(env, "netstat", &format!("/proc/net/{name}"))?;
    for line in text.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let (Some(here), Some(there)) =
            (words.get(1).and_then(|w| end(w)), words.get(2).and_then(|w| end(w)))
        else {
            continue;
        };
        let state = words.get(3).and_then(|w| usize::from_str_radix(w, 16).ok()).unwrap_or(0);
        let is_server = there.1 == 0;
        if !(options.has('a') || if options.has('l') { is_server } else { !is_server }) {
            continue;
        }
        let state = match state {
            _ if name.starts_with("tcp") => STATES.get(state).copied().unwrap_or(STATES[0]),
            1 => STATES[1],
            LISTENS => STATES[LISTENS],
            _ => "",
        };
        let mut out =
            format!("{name:<6}{:6}{:7} {:<width$} {:<width$} {state:<11}", 0, 0, show(here), show(there));
        if options.has('e') {
            let (user, inode) = (words.get(7).copied().unwrap_or("0"), words.get(9).copied().unwrap_or("0"));
            let user = match user.parse() {
                Ok(uid) if !options.has('n') => super::list::user_name(uid),
                _ => user.to_owned(),
            };
            let _ = write!(out, " {user:<10} {inode:<11}");
        }
        if options.has('p') {
            out += " -";
        }
        env.print(out + "\n")?;
    }
    Ok(())
}

fn named(env: &Env, options: &Options) -> Result<(), Stop> {
    const KINDS: [&str; 6] = ["", "STREAM", "DGRAM", "RAW", "RDM", "SEQPACKET"];
    for line in read(env, "netstat", "/proc/net/unix")?.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let number = |at: usize| words.get(at).and_then(|w| usize::from_str_radix(w, 16).ok()).unwrap_or(0);
        let (count, listens, kind, state) = (number(1), number(3) & 1 << 16 != 0, number(4), number(5));
        if state == 1 && listens && !(options.has('a') || options.has('l')) || options.has('l') && !listens {
            continue;
        }
        let sign = if listens { "[ ACC ]" } else { "[ ]" };
        let state = match state {
            1 if listens => "LISTENING",
            3 => "CONNECTED",
            _ => "",
        };
        let kind = KINDS.get(kind).copied().unwrap_or_default();
        let who = if options.has('p') { format!("{:<19} ", "-") } else { String::new() };
        let (inode, path) = (words.get(6).copied().unwrap_or("0"), words.get(7).copied().unwrap_or_default());
        env.print(format!("unix  {count:<6} {sign:<11} {kind:<10} {state:<13} {inode:<8} {who}{path}\n"))?;
    }
    Ok(())
}

fn routes(env: &Env, options: &Options) -> Result<(), Stop> {
    let text = read(env, "netstat", "/proc/net/route")?;
    let titles = if options.has('e') { "Metric Ref    Use" } else { "  MSS Window  irtt" };
    env.print(format!("Kernel IP routing table\nDestination\tGateway \tGenmask \tFlags {titles} Iface\n"))?;
    for line in text.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let address = |at: usize| {
            let word = words.get(at).and_then(|w| u32::from_str_radix(w, 16).ok()).unwrap_or(0);
            Ipv4Addr::from(word.to_le_bytes())
        };
        let gateway = if options.has('n') { "0.0.0.0" } else { "*" };
        let (name, to, mask) = (words.first().copied().unwrap_or_default(), address(1), address(7));
        let numbers = if options.has('e') { "0      0        0" } else { "    0 0          0" };
        let (to, mask) = (to.to_string(), mask.to_string());
        env.print(format!("{to:<15} {gateway:<15} {mask:<16}{:<6}{numbers} {name}\n", "U"))?;
    }
    Ok(())
}
