//! The socket calls of `libcore.io.Linux`.

use std::net::IpAddr;

use bareapk_os::Errno;
use bareapk_os::abi::*;
use bareapk_os::net::{Interface, Lookup, SockAddr, name_of, read_ip, write_ip};

use super::{fill, from_java, to_java, with_port};
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// `getaddrinfo` and its relatives, with the numbers of bionic.
const AI_NUMERICHOST: i32 = 4;
const EAI_NONAME: i32 = 8;

fn throw_gai(env: &Env, function: &str, error: i32) -> Thrown {
    let made = env
        .new_string(function)
        .and_then(|f| env.new_object("android/system/GaiException", "(Ljava/lang/String;I)V", (f, error)));
    made.map_or_else(|t| t, |e| env.throw_object(e))
}

/// The error for an app without the permission for the network. Java code makes a `SecurityException` of it.
fn forbidden(env: &Env, function: &str) -> Thrown {
    let make = || {
        let function = env.new_string(function)?;
        let cause = (function, Errno::EPERM.raw());
        let cause = env.new_object("android/system/ErrnoException", "(Ljava/lang/String;I)V", cause)?;
        let types = "(Ljava/lang/String;ILjava/lang/Throwable;)V";
        let error = Lookup::NoData as i32;
        env.new_object("android/system/GaiException", types, (function, error, cause))
    };
    make().map_or_else(|t| t, |e| env.throw_object(e))
}

fn look_up(env: &Env, _: Ref, name: Ref, hints: Ref, _network: i32) -> Result<Ref, Thrown> {
    let name = env.string(name)?;
    let flags: i32 = env.field(hints, "ai_flags")?;
    let family: i32 = env.field(hints, "ai_family")?;
    let found: Vec<(IpAddr, u32)> = match env.vm().os().numeric_address(&name) {
        Some(one) => vec![one],
        None if flags & AI_NUMERICHOST != 0 => {
            return Err(throw_gai(env, "android_getaddrinfo", EAI_NONAME));
        }
        None => {
            if env.vm().os().is_internet_forbidden() {
                return Err(forbidden(env, "android_getaddrinfo"));
            }
            let found = env.blocking(|| env.vm().os().resolve(&name, family));
            let found = found.map_err(|e| throw_gai(env, "android_getaddrinfo", e as i32))?;
            found.into_iter().map(|ip| (ip, 0)).collect()
        }
    };
    let list = env.ref_vec();
    for (ip, scope) in found {
        list.push(env.new_inet_address(ip, scope)?);
    }
    list.to_array(env.find_class("java/net/InetAddress")?)
}

fn accept(env: &Env, _: Ref, fd: Ref, peer: Ref) -> Result<Ref, Thrown> {
    let number = env.descriptor(fd)?;
    let (new, address) = env.waiting("accept", fd, |os| os.accept(number, SOCK_CLOEXEC))?;
    fill(env, peer, &address)?;
    env.new_descriptor(new)
}

fn connect(env: &Env, fd: Ref, to: &SockAddr) -> Result<(), Thrown> {
    let number = env.descriptor(fd)?;
    env.waiting("connect", fd, |os| os.connect(number, to))
}

fn send(
    env: &Env,
    fd: Ref,
    (from, at, count): (Ref, i32, i32),
    flags: i32,
    to: Option<&SockAddr>,
) -> Result<i32, Thrown> {
    let number = env.descriptor(fd)?;
    let place = env.bytes_place(from, at, count)? as usize;
    let done = env.waiting("sendto", fd, |os| {
        // SAFETY: the range was checked, and the object lives as long as this call.
        let data = unsafe { std::slice::from_raw_parts(place as *const u8, count.max(0) as usize) };
        os.sendto(number, data, flags, to)
    })?;
    Ok(done as i32)
}

fn receive(
    env: &Env,
    _: Ref,
    fd: Ref,
    to: Ref,
    at: i32,
    count: i32,
    flags: i32,
    source: Ref,
) -> Result<i32, Thrown> {
    let number = env.descriptor(fd)?;
    let place = env.bytes_place(to, at, count)? as usize;
    let (n, from) = env.waiting("recvfrom", fd, |os| {
        // SAFETY: the range was checked, and the object lives as long as this call.
        let data = unsafe { std::slice::from_raw_parts_mut(place as *mut u8, count.max(0) as usize) };
        os.recvfrom(number, data, flags)
    })?;
    if let Some(from @ SockAddr::Inet(_)) = &from {
        fill(env, source, from)?;
    }
    Ok(n as i32)
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = reg.class("libcore/io/Linux");
    c.method(
        "socket",
        "(III)Ljava/io/FileDescriptor;",
        |env: &Env, _: Ref, domain: i32, kind: i32, protocol: i32| {
            let fd = env.quick("socket", |os| os.socket(domain, kind, protocol))?;
            env.new_descriptor(fd)
        },
    )
    .method(
        "socketpair",
        "(IIILjava/io/FileDescriptor;Ljava/io/FileDescriptor;)V",
        |env: &Env, _: Ref, domain: i32, kind: i32, protocol: i32, a: Ref, b: Ref| {
            let (x, y) = env.quick("socketpair", |os| os.socketpair(domain, kind, protocol))?;
            env.set_field(a, "descriptor", x)?;
            env.set_field(b, "descriptor", y)
        },
    )
    .method(
        "bind",
        "(Ljava/io/FileDescriptor;Ljava/net/InetAddress;I)V",
        |env: &Env, _: Ref, fd: Ref, at: Ref, port: i32| {
            let (fd, at) = (env.descriptor(fd)?, with_port(env, at, port)?);
            env.quick("bind", |os| os.bind(fd, &at))
        },
    )
    .method(
        "bind",
        "(Ljava/io/FileDescriptor;Ljava/net/SocketAddress;)V",
        |env: &Env, _: Ref, fd: Ref, at: Ref| {
            let (fd, at) = (env.descriptor(fd)?, from_java(env, at)?);
            env.quick("bind", |os| os.bind(fd, &at))
        },
    )
    .method(
        "connect",
        "(Ljava/io/FileDescriptor;Ljava/net/InetAddress;I)V",
        |env: &Env, _: Ref, fd: Ref, to: Ref, port: i32| connect(env, fd, &with_port(env, to, port)?),
    )
    .method(
        "connect",
        "(Ljava/io/FileDescriptor;Ljava/net/SocketAddress;)V",
        |env: &Env, _: Ref, fd: Ref, to: Ref| connect(env, fd, &from_java(env, to)?),
    )
    .method("listen", "(Ljava/io/FileDescriptor;I)V", |env: &Env, _: Ref, fd: Ref, backlog: i32| {
        let fd = env.descriptor(fd)?;
        env.quick("listen", |os| os.listen(fd, backlog))
    })
    .method("shutdown", "(Ljava/io/FileDescriptor;I)V", |env: &Env, _: Ref, fd: Ref, how: i32| {
        let fd = env.descriptor(fd)?;
        env.quick("shutdown", |os| os.shutdown(fd, how))
    })
    .method("accept", "(Ljava/io/FileDescriptor;Ljava/net/SocketAddress;)Ljava/io/FileDescriptor;", accept)
    .method(
        "getsockname",
        "(Ljava/io/FileDescriptor;)Ljava/net/SocketAddress;",
        |env: &Env, _: Ref, fd: Ref| {
            let fd = env.descriptor(fd)?;
            to_java(env, &env.quick("getsockname", |os| os.getsockname(fd))?)
        },
    )
    .method(
        "getpeername",
        "(Ljava/io/FileDescriptor;)Ljava/net/SocketAddress;",
        |env: &Env, _: Ref, fd: Ref| {
            let fd = env.descriptor(fd)?;
            to_java(env, &env.quick("getpeername", |os| os.getpeername(fd))?)
        },
    )
    .method(
        "recvfromBytes",
        "(Ljava/io/FileDescriptor;Ljava/lang/Object;IIILjava/net/InetSocketAddress;)I",
        receive,
    )
    .method(
        "sendtoBytes",
        "(Ljava/io/FileDescriptor;Ljava/lang/Object;IIILjava/net/InetAddress;I)I",
        |env: &Env, _: Ref, fd: Ref, from: Ref, at: i32, count: i32, flags: i32, to: Ref, port: i32| {
            let to = to.non_null().map(|t| with_port(env, t, port)).transpose()?;
            send(env, fd, (from, at, count), flags, to.as_ref())
        },
    )
    .method(
        "sendtoBytes",
        "(Ljava/io/FileDescriptor;Ljava/lang/Object;IIILjava/net/SocketAddress;)I",
        |env: &Env, _: Ref, fd: Ref, from: Ref, at: i32, count: i32, flags: i32, to: Ref| {
            let to = to.non_null().map(|t| from_java(env, t)).transpose()?;
            send(env, fd, (from, at, count), flags, to.as_ref())
        },
    );
    names(reg);
    options(reg);
    interfaces(reg);
}

fn names(reg: &mut Registry) {
    reg.class("libcore/io/Linux")
        .method(
            "android_getaddrinfo",
            "(Ljava/lang/String;Landroid/system/StructAddrinfo;I)[Ljava/net/InetAddress;",
            look_up,
        )
        .method(
            "getnameinfo",
            "(Ljava/net/InetAddress;I)Ljava/lang/String;",
            |env: &Env, _: Ref, address: Ref, flags: i32| {
                const NI_NUMERICHOST: i32 = 2;
                const NI_NAMEREQD: i32 = 8;
                let (ip, scope) = env.inet_address(address)?;
                if flags & NI_NUMERICHOST == 0
                    && let Some(name) = name_of(ip)
                {
                    return Ok(name.to_owned());
                }
                // The session asks no server for a name, so the number is the answer.
                if flags & NI_NAMEREQD != 0 {
                    return Err(throw_gai(env, "getnameinfo", EAI_NONAME));
                }
                let interface =
                    env.vm().os().interfaces().into_iter().find(|i| scope != 0 && i.index == scope);
                let ip = write_ip(ip);
                Ok(interface.map_or_else(|| ip.clone(), |i| format!("{ip}%{}", i.name)))
            },
        )
        .method("gai_strerror", "(I)Ljava/lang/String;", |_: &Env, _: Ref, error: i32| match error {
            0 => "Success",
            1 => "Address family for hostname not supported",
            2 => "Temporary failure in name resolution",
            3 => "Invalid value for ai_flags",
            4 => "Non-recoverable failure in name resolution",
            5 => "ai_family not supported",
            6 => "Memory allocation failure",
            7 => "No address associated with hostname",
            8 => "hostname nor servname provided, or not known",
            _ => "Unknown error",
        })
        .method(
            "inet_pton",
            "(ILjava/lang/String;)Ljava/net/InetAddress;",
            |env: &Env, _: Ref, family: i32, text: String| match read_ip(&text) {
                Some(ip) if ip.is_ipv4() == (family == AF_INET) => env.new_inet_address(ip, 0),
                _ => Ok(Ref::NULL),
            },
        );
}

fn get(env: &Env, fd: Ref, level: i32, name: i32) -> Result<Vec<u8>, Thrown> {
    let fd = env.descriptor(fd)?;
    env.quick("getsockopt", |os| os.getsockopt(fd, level, name))
}

fn set(env: &Env, fd: Ref, level: i32, name: i32, value: &[u8]) -> Result<(), Thrown> {
    let fd = env.descriptor(fd)?;
    env.quick("setsockopt", |os| os.setsockopt(fd, level, name, value))
}

/// The number at an index of an option value.
fn int(value: &[u8], at: usize) -> i32 {
    value.get(at * 4..at * 4 + 4).map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn long(value: &[u8], at: usize) -> i64 {
    i64::from(int(value, at * 2) as u32) | i64::from(int(value, at * 2 + 1)) << 32
}

fn options(reg: &mut Registry) {
    let mut c = reg.class("libcore/io/Linux");
    for name in ["getsockoptInt", "getsockoptByte"] {
        c.method(
            name,
            "(Ljava/io/FileDescriptor;II)I",
            |env: &Env, _: Ref, fd: Ref, level: i32, name: i32| get(env, fd, level, name).map(|v| int(&v, 0)),
        );
    }
    for name in ["setsockoptInt", "setsockoptByte"] {
        c.method(
            name,
            "(Ljava/io/FileDescriptor;III)V",
            |env: &Env, _: Ref, fd: Ref, level: i32, name: i32, v: i32| {
                set(env, fd, level, name, &v.to_le_bytes())
            },
        );
    }
    c.method(
        "getsockoptInAddr",
        "(Ljava/io/FileDescriptor;II)Ljava/net/InetAddress;",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32| {
            let v = get(env, fd, level, name)?;
            env.new_inet_address(IpAddr::V4((int(&v, 0) as u32).to_le_bytes().into()), 0)
        },
    )
    .method(
        "getsockoptLinger",
        "(Ljava/io/FileDescriptor;II)Landroid/system/StructLinger;",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32| {
            let v = get(env, fd, level, name)?;
            env.new_object("android/system/StructLinger", "(II)V", (int(&v, 0), int(&v, 1)))
        },
    )
    .method(
        "getsockoptTimeval",
        "(Ljava/io/FileDescriptor;II)Landroid/system/StructTimeval;",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32| {
            if level != SOL_SOCKET || !matches!(name, SO_RCVTIMEO | SO_SNDTIMEO) {
                return Err(env.throw_argument("the option has no time as its value"));
            }
            let v = get(env, fd, level, name)?;
            env.new_object("android/system/StructTimeval", "(JJ)V", (long(&v, 0), long(&v, 1)))
        },
    )
    .method(
        "getsockoptUcred",
        "(Ljava/io/FileDescriptor;II)Landroid/system/StructUcred;",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32| {
            let v = get(env, fd, level, name)?;
            env.new_object("android/system/StructUcred", "(III)V", (int(&v, 0), int(&v, 1), int(&v, 2)))
        },
    )
    .method(
        "setsockoptLinger",
        "(Ljava/io/FileDescriptor;IILandroid/system/StructLinger;)V",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32, v: Ref| {
            let parts: [i32; 2] = [env.field(v, "l_onoff")?, env.field(v, "l_linger")?];
            set(env, fd, level, name, bytemuck::bytes_of(&parts.map(i32::to_le)))
        },
    )
    .method(
        "setsockoptTimeval",
        "(Ljava/io/FileDescriptor;IILandroid/system/StructTimeval;)V",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32, v: Ref| {
            let parts: [i64; 2] = [env.field(v, "tv_sec")?, env.field(v, "tv_usec")?];
            set(env, fd, level, name, bytemuck::bytes_of(&parts.map(i64::to_le)))
        },
    )
    .method(
        "setsockoptIfreq",
        "(Ljava/io/FileDescriptor;IILjava/lang/String;)V",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32, interface: String| {
            set(env, fd, level, name, interface.as_bytes())
        },
    )
    .method(
        "setsockoptIpMreqn",
        "(Ljava/io/FileDescriptor;III)V",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32, index: i32| {
            // `struct ip_mreqn`: a group, a local address, and the interface.
            set(env, fd, level, name, bytemuck::bytes_of(&[0, 0, index.to_le()]))
        },
    )
    .method(
        "setsockoptGroupReq",
        "(Ljava/io/FileDescriptor;IILandroid/system/StructGroupReq;)V",
        |env: &Env, _: Ref, fd: Ref, level: i32, name: i32, v: Ref| {
            // `struct group_req`: the interface, and the group as `struct sockaddr_storage` at 8.
            let index: i32 = env.field(v, "gr_interface")?;
            let group = with_port(env, env.field(v, "gr_group")?, 0)?.to_bytes();
            let mut value = vec![0; 136];
            value[..4].copy_from_slice(&index.to_le_bytes());
            value[8..8 + group.len()].copy_from_slice(&group);
            set(env, fd, level, name, &value)
        },
    );
}

fn interface(env: &Env, name: &str) -> Result<Interface, Thrown> {
    let found = env.vm().os().interfaces().into_iter().find(|i| i.name == name);
    found.ok_or_else(|| env.throw_errno("ioctl", Errno::ENODEV))
}

/// The address of a network with this many leading ones.
fn mask(ip: IpAddr, bits: u8) -> IpAddr {
    let bits = u32::from(bits);
    match ip {
        IpAddr::V4(_) => IpAddr::V4(u32::MAX.checked_shl(32 - bits).unwrap_or(0).into()),
        IpAddr::V6(_) => IpAddr::V6(u128::MAX.checked_shl(128 - bits).unwrap_or(0).into()),
    }
}

fn broadcast(ip: IpAddr, bits: u8) -> Option<IpAddr> {
    match (ip, mask(ip, bits)) {
        (IpAddr::V4(ip), IpAddr::V4(mask)) if bits < 31 => {
            Some(IpAddr::V4((u32::from(ip) | !u32::from(mask)).into()))
        }
        _ => None,
    }
}

fn interfaces(reg: &mut Registry) {
    /// `IFF_BROADCAST`.
    const BROADCAST: u32 = 2;
    reg.class("libcore/io/Linux")
        .method("getifaddrs", "()[Landroid/system/StructIfaddrs;", |env: &Env, _: Ref| {
            let list = env.ref_vec();
            let address = "Ljava/net/InetAddress;";
            let init = format!("(Ljava/lang/String;I{address}{address}{address}[B)V");
            for i in env.vm().os().interfaces() {
                let name = env.new_string(&i.name)?;
                for (ip, bits) in &i.addresses {
                    let scope =
                        if matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()) { i.index } else { 0 };
                    let far = broadcast(*ip, *bits).filter(|_| i.flags & BROADCAST != 0);
                    let args = (
                        name,
                        i.flags as i32,
                        env.new_inet_address(*ip, scope)?,
                        env.new_inet_address(mask(*ip, *bits), 0)?,
                        far.map_or(Ok(Ref::NULL), |f| env.new_inet_address(f, 0))?,
                        // Apps do not get to see hardware addresses.
                        Ref::NULL,
                    );
                    list.push(env.new_object("android/system/StructIfaddrs", &init, args)?);
                }
            }
            list.to_array(env.find_class("android/system/StructIfaddrs")?)
        })
        .method("if_indextoname", "(I)Ljava/lang/String;", |env: &Env, _: Ref, index: i32| {
            env.vm().os().interfaces().into_iter().find(|i| i.index as i32 == index).map(|i| i.name)
        })
        .method("if_nametoindex", "(Ljava/lang/String;)I", |env: &Env, _: Ref, name: String| {
            env.vm().os().interfaces().into_iter().find(|i| i.name == name).map_or(0, |i| i.index as i32)
        })
        .method(
            "ioctlFlags",
            "(Ljava/io/FileDescriptor;Ljava/lang/String;)I",
            |env: &Env, _: Ref, _: Ref, name: String| interface(env, &name).map(|i| i.flags as i32),
        )
        .method(
            "ioctlMTU",
            "(Ljava/io/FileDescriptor;Ljava/lang/String;)I",
            |env: &Env, _: Ref, _: Ref, name: String| interface(env, &name).map(|i| i.mtu as i32),
        )
        .method(
            "ioctlInetAddress",
            "(Ljava/io/FileDescriptor;ILjava/lang/String;)Ljava/net/InetAddress;",
            |env: &Env, _: Ref, _: Ref, request: i32, name: String| {
                let i = interface(env, &name)?;
                let first = i.addresses.iter().find(|a| a.0.is_ipv4());
                let (ip, bits) = *first.ok_or_else(|| env.throw_errno("ioctl", Errno::EADDRNOTAVAIL))?;
                // SIOCGIFADDR, SIOCGIFBRDADDR and SIOCGIFNETMASK.
                let found = match request {
                    0x8915 => Some(ip),
                    0x8919 => broadcast(ip, bits),
                    0x891b => Some(mask(ip, bits)),
                    _ => None,
                };
                let found = found.ok_or_else(|| env.throw_errno("ioctl", Errno::EINVAL))?;
                env.new_inet_address(found, 0)
            },
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks() {
        let ip = "10.1.2.3".parse().unwrap();
        assert_eq!(mask(ip, 20).to_string(), "255.255.240.0");
        assert_eq!(mask(ip, 0).to_string(), "0.0.0.0");
        assert_eq!(broadcast(ip, 24).unwrap().to_string(), "10.1.2.255");
        assert_eq!(broadcast(ip, 32), None);
        assert_eq!(mask("::1".parse().unwrap(), 64).to_string(), "ffff:ffff:ffff:ffff::");
        assert_eq!(long(&[1, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], 1), -1);
    }
}
