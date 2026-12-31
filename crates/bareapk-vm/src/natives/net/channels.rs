//! Sockets of `sun.nio.ch` and the streams of `java.net.Socket`.

use std::net::SocketAddr;
use std::time::Duration;

use bareapk_os::abi::*;
use bareapk_os::net::{SockAddr, UnixAddr};
use bareapk_os::{EpollEvent, Errno, Fd, PollFd};

use super::super::nio::{INTERRUPTED, NOT_READY, bytes, count, vectors};
use super::{scope, to_java, with_port};
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// The exception that `java.net` has for an error.
fn throw_socket(env: &Env, e: Errno) -> Thrown {
    let class = match e {
        Errno::EPROTO => "java/net/ProtocolException",
        Errno::ECONNREFUSED | Errno::ETIMEDOUT | Errno::ENOTCONN => "java/net/ConnectException",
        Errno::EHOSTUNREACH => "java/net/NoRouteToHostException",
        Errno::EADDRINUSE | Errno::EADDRNOTAVAIL | Errno::EACCES | Errno::EPERM => "java/net/BindException",
        _ => "java/net/SocketException",
    };
    env.throw(class, e.message())
}

/// Waits for a socket of a stream. If another thread closes it meanwhile, the exception says so. Programs know a lost connection
/// by the class and the text.
fn stream_call<T>(
    env: &Env,
    fd: Ref,
    mut call: impl FnMut(&bareapk_os::Os) -> bareapk_os::Result<T>,
) -> Result<T, Thrown> {
    loop {
        return match env.blocking(|| call(env.vm().os())) {
            Ok(v) => Ok(v),
            Err(Errno::EINTR) if env.descriptor(fd)? != -1 => continue,
            Err(Errno::EINTR | Errno::EBADF) => Err(env.throw("java/net/SocketException", "Socket closed")),
            Err(Errno::ECONNRESET) => Err(env.throw("sun/net/ConnectionResetException", "Connection reset")),
            Err(e) => Err(env.throw("java/net/SocketException", e.message())),
        };
    }
}

/// A call that ends at once.
fn now<T>(
    env: &Env,
    fd: Ref,
    call: impl FnOnce(&bareapk_os::Os, Fd) -> bareapk_os::Result<T>,
) -> Result<T, Thrown> {
    let fd = env.descriptor(fd)?;
    call(env.vm().os(), fd).map_err(|e| throw_socket(env, e))
}

/// A result, or the number that tells the Java code why there is none.
fn status<T>(env: &Env, done: bareapk_os::Result<T>) -> Result<Result<T, i32>, Thrown> {
    match done {
        Ok(v) => Ok(Ok(v)),
        Err(Errno::EAGAIN | Errno::EINPROGRESS) => Ok(Err(NOT_READY as i32)),
        Err(Errno::EINTR) => Ok(Err(INTERRUPTED as i32)),
        Err(e) => Err(throw_socket(env, e)),
    }
}

fn wait(ms: i64) -> Option<Duration> {
    u64::try_from(ms).ok().map(Duration::from_millis)
}

/// Waits for events of one descriptor. Gives those that came.
fn poll_one(env: &Env, fd: Fd, events: i32, ms: i64) -> bareapk_os::Result<i32> {
    let mut entry = [PollFd { fd, events: events as i16, revents: 0 }];
    env.blocking(|| env.vm().os().poll(&mut entry, wait(ms)))?;
    Ok(entry[0].revents.into())
}

pub(super) fn register(reg: &mut Registry) {
    net(reg);
    options(reg);
    groups(reg);
    streams(reg);
    datagrams(reg);
    selectors(reg);
    unix(reg);
    asynchronous(reg);
}

fn net(reg: &mut Registry) {
    let mut c = reg.class("sun/nio/ch/Net");
    for (name, value) in [
        ("pollinValue", POLLIN),
        ("polloutValue", POLLOUT),
        ("pollerrValue", POLLERR),
        ("pollhupValue", POLLHUP),
        ("pollnvalValue", POLLNVAL),
        ("pollconnValue", POLLOUT),
    ] {
        c.method(name, "()S", move |_: &Env| value as i16);
    }
    c.method("isIPv6Available0", "()Z", |_: &Env| true)
        .method("isExclusiveBindAvailable", "()I", |_: &Env| -1)
        .method("canIPv6SocketJoinIPv4Group0", "()Z", |_: &Env| true)
        .method("canJoin6WithIPv4Group0", "()Z", |_: &Env| false)
        .method("socket0", "(ZZZZ)I", |env: &Env, v6: bool, stream: bool, reuse: bool, _: bool| {
            let domain = if v6 { AF_INET6 } else { AF_INET };
            let kind = if stream { SOCK_STREAM } else { SOCK_DGRAM };
            let os = env.vm().os();
            let made = os.socket(domain, kind | SOCK_CLOEXEC, 0).and_then(|fd| {
                if v6 {
                    os.setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &0i32.to_le_bytes())?;
                }
                if reuse {
                    os.setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &1i32.to_le_bytes())?;
                }
                Ok(fd)
            });
            made.map_err(|e| throw_socket(env, e))
        })
        .method(
            "bind0",
            "(Ljava/io/FileDescriptor;ZZLjava/net/InetAddress;I)V",
            |env: &Env, fd: Ref, _: bool, _: bool, at: Ref, port: i32| {
                let at = with_port(env, at, port)?;
                now(env, fd, |os, fd| os.bind(fd, &at))
            },
        )
        .method("listen", "(Ljava/io/FileDescriptor;I)V", |env: &Env, fd: Ref, backlog: i32| {
            now(env, fd, |os, fd| os.listen(fd, backlog))
        })
        .method(
            "connect0",
            "(ZLjava/io/FileDescriptor;Ljava/net/InetAddress;I)I",
            |env: &Env, _: bool, fd: Ref, to: Ref, port: i32| {
                let (fd, to) = (env.descriptor(fd)?, with_port(env, to, port)?);
                let done = env.blocking(|| env.vm().os().connect(fd, &to));
                status(env, done).map(|r| r.map_or_else(|e| e, |()| 1))
            },
        )
        .method("shutdown", "(Ljava/io/FileDescriptor;I)V", |env: &Env, fd: Ref, how: i32| {
            let fd = env.descriptor(fd)?;
            match env.vm().os().shutdown(fd, how) {
                Ok(()) | Err(Errno::ENOTCONN) => Ok(()),
                Err(e) => Err(throw_socket(env, e)),
            }
        })
        .method("poll", "(Ljava/io/FileDescriptor;IJ)I", |env: &Env, fd: Ref, events: i32, ms: i64| {
            match poll_one(env, env.descriptor(fd)?, events, ms) {
                Ok(n) => Ok(n),
                // Java looks at the time again.
                Err(Errno::EINTR) => Ok(0),
                Err(e) => Err(throw_socket(env, e)),
            }
        });
    for (name, remote) in [("localPort", false), ("remotePort", true)] {
        c.method(name, "(Ljava/io/FileDescriptor;)I", move |env: &Env, fd: Ref| {
            Ok::<_, Thrown>(end(env, fd, remote)?.map_or(0, |a| i32::from(a.port())))
        });
    }
    for (name, remote) in [("localInetAddress", false), ("remoteInetAddress", true)] {
        c.method(name, "(Ljava/io/FileDescriptor;)Ljava/net/InetAddress;", move |env: &Env, fd: Ref| {
            end(env, fd, remote)?.map_or(Ok(Ref::NULL), |a| env.new_inet_address(a.ip(), scope(&a)))
        });
    }
}

/// One of the two addresses of a socket.
fn end(env: &Env, fd: Ref, remote: bool) -> Result<Option<SocketAddr>, Thrown> {
    let address = now(env, fd, |os, fd| if remote { os.getpeername(fd) } else { os.getsockname(fd) })?;
    Ok(if let SockAddr::Inet(a) = address { Some(a) } else { None })
}

fn options(reg: &mut Registry) {
    reg.class("sun/nio/ch/Net")
        .method(
            "getIntOption0",
            "(Ljava/io/FileDescriptor;ZII)I",
            |env: &Env, fd: Ref, _: bool, level: i32, name: i32| {
                let v = now(env, fd, |os, fd| os.getsockopt(fd, level, name))?;
                let int =
                    |at: usize| v.get(at..at + 4).map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                Ok::<_, Thrown>(match (level, name) {
                    (SOL_SOCKET, SO_LINGER) => {
                        if int(0) != 0 {
                            int(4)
                        } else {
                            -1
                        }
                    }
                    // Linux tells twice the size, because it counts its own data too.
                    (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => int(0) / 2,
                    _ => int(0),
                })
            },
        )
        .method(
            "setIntOption0",
            "(Ljava/io/FileDescriptor;ZIIIZ)V",
            |env: &Env, fd: Ref, _: bool, level: i32, name: i32, value: i32, is_v6: bool| {
                now(env, fd, |os, fd| {
                    if (level, name) == (SOL_SOCKET, SO_LINGER) {
                        let parts = [i32::from(value >= 0), value.max(0)].map(i32::to_le_bytes);
                        return os.setsockopt(fd, level, name, &parts.concat());
                    }
                    os.setsockopt(fd, level, name, &value.to_le_bytes())?;
                    // A socket for both families has the type of service of IPv4 too.
                    if is_v6 && (level, name) == (IPPROTO_IPV6, IPV6_TCLASS) {
                        os.setsockopt(fd, IPPROTO_IP, IP_TOS, &value.to_le_bytes())?;
                    }
                    Ok(())
                })
            },
        )
        .method("setInterface4", "(Ljava/io/FileDescriptor;I)V", |env: &Env, fd: Ref, ip: i32| {
            now(env, fd, |os, fd| os.setsockopt(fd, IPPROTO_IP, IP_MULTICAST_IF, &ip.to_be_bytes()))
        })
        .method("getInterface4", "(Ljava/io/FileDescriptor;)I", |env: &Env, fd: Ref| {
            let v = now(env, fd, |os, fd| os.getsockopt(fd, IPPROTO_IP, IP_MULTICAST_IF))?;
            Ok::<_, Thrown>(v.get(..4).map_or(0, |b| i32::from_be_bytes([b[0], b[1], b[2], b[3]])))
        })
        .method("setInterface6", "(Ljava/io/FileDescriptor;I)V", |env: &Env, fd: Ref, index: i32| {
            now(env, fd, |os, fd| os.setsockopt(fd, IPPROTO_IPV6, IPV6_MULTICAST_IF, &index.to_le_bytes()))
        })
        .method("getInterface6", "(Ljava/io/FileDescriptor;)I", |env: &Env, fd: Ref| {
            let v = now(env, fd, |os, fd| os.getsockopt(fd, IPPROTO_IPV6, IPV6_MULTICAST_IF))?;
            Ok::<_, Thrown>(v.get(..4).map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        });
}

/// What the Java code expects for a filter that the system does not have.
const UNAVAILABLE: i32 = NOT_READY as i32;

fn groups(reg: &mut Registry) {
    let mut c = reg.class("sun/nio/ch/Net");
    c.method(
        "joinOrDrop4",
        "(ZLjava/io/FileDescriptor;III)I",
        |env: &Env, join: bool, fd: Ref, group: i32, interface: i32, source: i32| {
            if source != 0 {
                return Ok(UNAVAILABLE);
            }
            let name = if join { IP_ADD_MEMBERSHIP } else { IP_DROP_MEMBERSHIP };
            let value = [group.to_be_bytes(), interface.to_be_bytes()].concat();
            now(env, fd, |os, fd| os.setsockopt(fd, IPPROTO_IP, name, &value)).map(|()| 0)
        },
    )
    .method(
        "joinOrDrop6",
        "(ZLjava/io/FileDescriptor;[BI[B)I",
        |env: &Env, join: bool, fd: Ref, group: Ref, index: i32, source: Ref| {
            if !source.is_null() {
                return Ok(UNAVAILABLE);
            }
            let name = if join { IPV6_JOIN_GROUP } else { IPV6_LEAVE_GROUP };
            let mut value: Vec<u8> = bytemuck::cast_slice(&env.read_array::<i8>(group)?).to_vec();
            value.extend(index.to_le_bytes());
            now(env, fd, |os, fd| os.setsockopt(fd, IPPROTO_IPV6, name, &value)).map(|()| 0)
        },
    )
    .method(
        "blockOrUnblock4",
        "(ZLjava/io/FileDescriptor;III)I",
        |_: &Env, _: bool, _: Ref, _: i32, _: i32, _: i32| UNAVAILABLE,
    )
    .method(
        "blockOrUnblock6",
        "(ZLjava/io/FileDescriptor;[BI[B)I",
        |_: &Env, _: bool, _: Ref, _: Ref, _: i32, _: Ref| UNAVAILABLE,
    );
}

/// Takes the next connection. The new descriptor and the address go into objects of the caller.
fn accept(env: &Env, fd: Ref, new: Ref, addresses: Ref) -> Result<i32, Thrown> {
    let number = env.descriptor(fd)?;
    let done = env.blocking(|| env.vm().os().accept(number, SOCK_CLOEXEC));
    match status(env, done)? {
        Err(why) => Ok(why),
        Ok((made, from)) => {
            env.set_field(new, "descriptor", made)?;
            env.elements::<Ref>(addresses)?.set(0, to_java(env, &from)?);
            Ok(1)
        }
    }
}

/// Tells if a connection is there: 1 for yes, or why it is not.
fn check_connect(env: &Env, fd: Fd, block: bool) -> Result<i32, Thrown> {
    let events = match poll_one(env, fd, POLLOUT as i32, if block { -1 } else { 0 }) {
        Ok(e) => e as u32,
        Err(Errno::EINTR) => return Ok(INTERRUPTED as i32),
        Err(e) => return Err(throw_socket(env, e)),
    };
    if events == 0 {
        return Ok(NOT_READY as i32);
    }
    let v = env.vm().os().getsockopt(fd, SOL_SOCKET, SO_ERROR).map_err(|e| throw_socket(env, e))?;
    let error = v.get(..4).map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    match error {
        0 if events & POLLHUP != 0 => Err(throw_socket(env, Errno::ENOTCONN)),
        0 => Ok(1),
        e => Err(throw_socket(env, Errno::from_raw(e))),
    }
}

fn streams(reg: &mut Registry) {
    let accept0 = "(Ljava/io/FileDescriptor;Ljava/io/FileDescriptor;[Ljava/net/InetSocketAddress;)I";
    reg.class("sun/nio/ch/ServerSocketChannelImpl").method("initIDs", "()V", |_: &Env| {}).method(
        "accept0",
        accept0,
        |env: &Env, _: Ref, fd: Ref, new: Ref, addresses: Ref| accept(env, fd, new, addresses),
    );
    reg.class("sun/nio/ch/UnixAsynchronousServerSocketChannelImpl")
        .method("initIDs", "()V", |_: &Env| {})
        .method("accept0", accept0, |env: &Env, _: Ref, fd: Ref, new: Ref, addresses: Ref| {
            accept(env, fd, new, addresses)
        });
    reg.class("sun/nio/ch/UnixAsynchronousSocketChannelImpl").method(
        "checkConnect",
        "(I)V",
        |env: &Env, fd: i32| check_connect(env, fd, false).map(|_| ()),
    );
    reg.class("sun/nio/ch/SocketChannelImpl")
        .method(
            "checkConnect",
            "(Ljava/io/FileDescriptor;ZZ)I",
            |env: &Env, fd: Ref, block: bool, _: bool| check_connect(env, env.descriptor(fd)?, block),
        )
        .method("sendOutOfBandData", "(Ljava/io/FileDescriptor;B)I", |env: &Env, fd: Ref, b: i8| {
            let fd = env.descriptor(fd)?;
            let done = env.blocking(|| env.vm().os().sendto(fd, &[b as u8], MSG_OOB, None));
            count(env, done, 1, false).map(|n| n as i32)
        });
    reg.class("java/net/SocketInputStream").method(
        "socketRead0",
        "(Ljava/io/FileDescriptor;[BIII)I",
        |env: &Env, _: Ref, fd: Ref, to: Ref, at: i32, n: i32, ms: i32| {
            let number = env.descriptor(fd)?;
            if ms > 0 {
                let mut entry = [PollFd { fd: number, events: POLLIN as i16, revents: 0 }];
                if stream_call(env, fd, |os| os.poll(&mut entry, wait(ms.into())))? == 0 {
                    return Err(env.throw("java/net/SocketTimeoutException", "Read timed out"));
                }
            }
            let place = env.bytes_place(to, at, n)?;
            // SAFETY: the array has these bytes, and it does not move. Java code that uses them meanwhile sees any of them, as on
            // a phone.
            let data = unsafe { std::slice::from_raw_parts_mut(place, n.max(0) as usize) };
            Ok::<_, Thrown>(stream_call(env, fd, |os| os.recvfrom(number, data, 0))?.0 as i32)
        },
    );
    reg.class("java/net/SocketOutputStream").method(
        "socketWrite0",
        "(Ljava/io/FileDescriptor;[BII)V",
        |env: &Env, _: Ref, fd: Ref, from: Ref, at: i32, n: i32| {
            let number = env.descriptor(fd)?;
            let mut data = vec![0; n.max(0) as usize];
            env.array_range::<i8>(from, at, n)?.read(0, bytemuck::cast_slice_mut(&mut data));
            let mut rest = &data[..];
            while !rest.is_empty() {
                rest = &rest[stream_call(env, fd, |os| os.sendto(number, rest, MSG_NOSIGNAL, None))?..];
            }
            Ok::<_, Thrown>(())
        },
    );
}

fn datagrams(reg: &mut Registry) {
    let mut c = reg.class("sun/nio/ch/DatagramDispatcher");
    c.method("read0", "(Ljava/io/FileDescriptor;JI)I", |env: &Env, fd: Ref, at: i64, n: i32| {
        let fd = env.descriptor(fd)?;
        // SAFETY: see `bytes`.
        let done = env.blocking(|| env.vm().os().recvfrom(fd, unsafe { bytes(at, n as usize) }, 0));
        // An empty message is not the end.
        datagram(env, done.map(|d| d.0)).map(|n| n as i32)
    })
    .method("write0", "(Ljava/io/FileDescriptor;JI)I", |env: &Env, fd: Ref, at: i64, n: i32| {
        let fd = env.descriptor(fd)?;
        // SAFETY: see `bytes`.
        let done = env.blocking(|| env.vm().os().sendto(fd, unsafe { bytes(at, n as usize) }, 0, None));
        datagram(env, done).map(|n| n as i32)
    })
    // The parts of a message must go in one call.
    .method("readv0", "(Ljava/io/FileDescriptor;JI)J", |env: &Env, fd: Ref, at: i64, n: i32| {
        let fd = env.descriptor(fd)?;
        let parts = vectors(at, n);
        let mut data = vec![0; parts.iter().map(|p| p.1).sum()];
        let done = env.blocking(|| env.vm().os().recvfrom(fd, &mut data, 0)).map(|d| d.0.min(data.len()));
        let mut rest = &data[..done.as_ref().map_or(0, |n| *n)];
        for (at, len) in parts {
            let (part, later) = rest.split_at(len.min(rest.len()));
            // SAFETY: see `bytes`.
            unsafe { bytes(at, part.len()) }.copy_from_slice(part);
            rest = later;
        }
        datagram(env, done)
    })
    .method("writev0", "(Ljava/io/FileDescriptor;JI)J", |env: &Env, fd: Ref, at: i64, n: i32| {
        let fd = env.descriptor(fd)?;
        // SAFETY: see `bytes`.
        let data: Vec<u8> = vectors(at, n).iter().flat_map(|p| unsafe { bytes(p.0, p.1) }.to_vec()).collect();
        let done = env.blocking(|| env.vm().os().sendto(fd, &data, 0, None));
        datagram(env, done)
    });
    reg.class("sun/nio/ch/DatagramChannelImpl")
        .method("initIDs", "()V", |_: &Env| {})
        .method("disconnect0", "(Ljava/io/FileDescriptor;Z)V", |env: &Env, fd: Ref, _: bool| {
            now(env, fd, |os, fd| os.connect(fd, &SockAddr::Unspecified))
        })
        .method("receive0", "(Ljava/io/FileDescriptor;JIZ)I", receive)
        .method(
            "send0",
            "(ZLjava/io/FileDescriptor;JILjava/net/InetAddress;I)I",
            |env: &Env, _: Ref, _: bool, fd: Ref, at: i64, n: i32, to: Ref, port: i32| {
                let (fd, to) = (env.descriptor(fd)?, with_port(env, to, port)?);
                // SAFETY: see `bytes`.
                let done =
                    env.blocking(|| env.vm().os().sendto(fd, unsafe { bytes(at, n as usize) }, 0, Some(&to)));
                datagram(env, done).map(|n| n as i32)
            },
        );
}

fn datagram(env: &Env, done: bareapk_os::Result<usize>) -> Result<i64, Thrown> {
    if matches!(done, Err(Errno::ECONNREFUSED)) {
        return Err(env.throw("java/net/PortUnreachableException", ""));
    }
    Ok(status(env, done)?.map_or_else(i64::from, |n| n as i64))
}

fn receive(env: &Env, this: Ref, fd: Ref, at: i64, n: i32, connected: bool) -> Result<i32, Thrown> {
    let fd = env.descriptor(fd)?;
    let (n, from) = loop {
        // SAFETY: see `bytes`.
        let done = env.blocking(|| env.vm().os().recvfrom(fd, unsafe { bytes(at, n.max(0) as usize) }, 0));
        match done {
            // Only a connected socket hears that nobody listens.
            Err(Errno::ECONNREFUSED) if !connected => {}
            Err(Errno::ECONNREFUSED) => return Err(env.throw("java/net/PortUnreachableException", "")),
            done => match status(env, done)? {
                Ok(d) => break d,
                Err(why) => return Ok(why),
            },
        }
    };
    if let Some(from @ SockAddr::Inet(_)) = &from {
        env.set_field(this, "sender", to_java(env, from)?)?;
    }
    Ok(n as i32)
}

/// Sends a byte to a selector that waits.
fn wake(env: &Env, fd: i32) -> Result<(), Thrown> {
    env.vm().os().write(fd, &[1]).map(drop).map_err(|e| env.throw_io(e.message()))
}

fn selectors(reg: &mut Registry) {
    reg.class("sun/nio/ch/PollArrayWrapper")
        .method("poll0", "(JIJ)I", |env: &Env, _: Ref, at: i64, n: i32, ms: i64| {
            // SAFETY: Java filled `n` entries of `struct pollfd`, 8 bytes each.
            let raw = unsafe { bytes(at, n.max(0) as usize * 8) };
            let mut fds: Vec<PollFd> = raw
                .as_chunks::<8>()
                .0
                .iter()
                .map(|e| PollFd {
                    fd: i32::from_le_bytes([e[0], e[1], e[2], e[3]]),
                    events: i16::from_le_bytes([e[4], e[5]]),
                    revents: 0,
                })
                .collect();
            let done = env.blocking(|| env.vm().os().poll(&mut fds, wait(ms)));
            for (e, f) in raw.as_chunks_mut::<8>().0.iter_mut().zip(&fds) {
                e[6..].copy_from_slice(&f.revents.to_le_bytes());
            }
            match done {
                Ok(n) => Ok(n as i32),
                Err(Errno::EINTR) => Ok(0),
                Err(e) => Err(env.throw_io(e.message())),
            }
        })
        .method("interrupt", "(I)V", wake);
    // The entries have the events in the first word and the descriptor in the second.
    const ENTRY: usize = 12;
    reg.class("sun/nio/ch/EPoll")
        .method("eventSize", "()I", |_: &Env| ENTRY as i32)
        .method("eventsOffset", "()I", |_: &Env| 0)
        .method("dataOffset", "()I", |_: &Env| 4)
        .method("epollCreate", "()I", |env: &Env| {
            env.vm().os().epoll_create(EPOLL_CLOEXEC).map_err(|e| env.throw_io(e.message()))
        })
        .method("epollCtl", "(IIII)I", |env: &Env, epoll: i32, operation: i32, fd: i32, events: i32| {
            let event = EpollEvent { events: events as u32, data: fd as u32 as u64 };
            env.vm().os().epoll_ctl(epoll, operation, fd, event).map_or_else(Errno::raw, |()| 0)
        })
        .method("epollWait", "(IJI)I", |env: &Env, epoll: i32, at: i64, n: i32| {
            let mut found = vec![EpollEvent::default(); n.max(0) as usize];
            loop {
                match env.blocking(|| env.vm().os().epoll_wait(epoll, &mut found, None)) {
                    Ok(n) => {
                        // SAFETY: Java has room for as many entries as it asked for.
                        let raw = unsafe { bytes(at, n * ENTRY) };
                        for (e, f) in raw.as_chunks_mut::<ENTRY>().0.iter_mut().zip(&found) {
                            e[..4].copy_from_slice(&f.events.to_le_bytes());
                            e[4..].copy_from_slice(&f.data.to_le_bytes());
                        }
                        return Ok(n as i32);
                    }
                    Err(Errno::EINTR) => {}
                    Err(e) => return Err(env.throw_io(e.message())),
                }
            }
        });
}

fn path(bytes: &[i8]) -> SockAddr {
    if bytes.is_empty() {
        SockAddr::Unix(UnixAddr::Unnamed)
    } else {
        SockAddr::unix_path(bytemuck::cast_slice::<i8, u8>(bytes))
    }
}

fn path_of(env: &Env, address: &SockAddr) -> Result<Ref, Thrown> {
    let bytes = if let SockAddr::Unix(UnixAddr::Path(p)) = address { &p[..] } else { &[] };
    env.new_array_from::<i8>(bytemuck::cast_slice(bytes))
}

fn unix(reg: &mut Registry) {
    reg.class("sun/nio/ch/UnixDomainSockets")
        .method("init", "()Z", |_: &Env| true)
        .method("socket0", "()I", |env: &Env| {
            env.vm().os().socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0).map_err(|e| throw_socket(env, e))
        })
        .method("bind0", "(Ljava/io/FileDescriptor;[B)V", |env: &Env, fd: Ref, at: Ref| {
            let at = path(&env.read_array(at)?);
            now(env, fd, |os, fd| os.bind(fd, &at))
        })
        .method("connect0", "(Ljava/io/FileDescriptor;[B)I", |env: &Env, fd: Ref, to: Ref| {
            let (fd, to) = (env.descriptor(fd)?, path(&env.read_array(to)?));
            let done = env.blocking(|| env.vm().os().connect(fd, &to));
            status(env, done).map(|r| r.map_or_else(|e| e, |()| 1))
        })
        .method("localAddress0", "(Ljava/io/FileDescriptor;)[B", |env: &Env, fd: Ref| {
            path_of(env, &now(env, fd, |os, fd| os.getsockname(fd))?)
        })
        .method(
            "accept0",
            "(Ljava/io/FileDescriptor;Ljava/io/FileDescriptor;[Ljava/lang/Object;)I",
            |env: &Env, fd: Ref, new: Ref, addresses: Ref| {
                let number = env.descriptor(fd)?;
                let done = env.blocking(|| env.vm().os().accept(number, SOCK_CLOEXEC));
                match status(env, done)? {
                    Err(why) => Ok(why),
                    Ok((made, from)) => {
                        env.set_field(new, "descriptor", made)?;
                        env.elements::<Ref>(addresses)?.set(0, path_of(env, &from)?);
                        Ok::<_, Thrown>(1)
                    }
                }
            },
        );
}

fn asynchronous(reg: &mut Registry) {
    let pair = |env: &Env, out: Ref| {
        let (a, b) = env
            .vm()
            .os()
            .socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0)
            .map_err(|e| env.throw_io(e.message()))?;
        env.elements::<i32>(out)?.write(0, &[a, b]);
        Ok::<_, Thrown>(())
    };
    reg.class("sun/nio/ch/EPollPort")
        .method("socketpair", "([I)V", pair)
        .method("interrupt", "(I)V", wake)
        .method("drain1", "(I)V", |env: &Env, fd: i32| {
            let done = env.blocking(|| env.vm().os().read(fd, &mut [0]));
            done.map(drop).map_err(|e| env.throw_io(e.message()))
        })
        .method("close0", "(I)V", |env: &Env, fd: i32| {
            env.blocking(|| env.vm().os().close(fd)).map_err(|e| env.throw_io(e.message()))
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(path(&[]), SockAddr::Unix(UnixAddr::Unnamed));
        assert_eq!(path(&[47, 97]), SockAddr::unix_path("/a"));
        assert_eq!(wait(-1), None);
    }
}
