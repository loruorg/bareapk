//! Sockets inside the session and to the outside.

mod common;

use std::io::{IoSliceMut, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_os::abi::*;
use bareapk_os::{
    Actor, Connection, Control, EpollEvent, Errno, Fd, Lookup, NetworkPolicy, OpenPorts, Os, PollFd, Proxy,
    ProxyKind, SockAddr, UnixAddr, act_as, net::name_of,
};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use common::{APP, session};

fn inet(a: &str) -> SockAddr {
    SockAddr::Inet(a.parse().unwrap())
}

fn port(os: &Os, fd: Fd) -> u16 {
    match os.getsockname(fd).unwrap() {
        SockAddr::Inet(a) => a.port(),
        other => panic!("{other:?}"),
    }
}

fn error(os: &Os, fd: Fd) -> i32 {
    i32::from_le_bytes(os.getsockopt(fd, SOL_SOCKET, SO_ERROR).unwrap().try_into().unwrap())
}

#[test]
fn an_app_without_the_permission_has_no_internet() {
    let s = session();
    s.forbid_internet(true);
    assert_eq!(s.socket(AF_INET, SOCK_STREAM, 0), Err(Errno::EPERM));
    assert_eq!(s.resolve("bareapk.com", AF_UNSPEC), Err(Lookup::NoData));
    assert!(s.socket(AF_UNIX, SOCK_STREAM, 0).is_ok());
    s.forbid_internet(false);
    assert!(s.socket(AF_INET6, SOCK_DGRAM, 0).is_ok());
}

/// Tools look here for the sockets that an app has opened for them.
#[test]
fn the_shell_sees_the_unix_sockets_that_have_a_name() {
    const SHELL: Actor = Actor { uid: 2000, gid: 2000, groups: &[2000] };
    let s = session();
    let read = || {
        let fd = s.open("/proc/net/unix", O_RDONLY, 0)?;
        let mut text = vec![0; 4096];
        let count = s.read(fd, &mut text)?;
        s.close(fd)?;
        Ok::<_, Errno>(String::from_utf8_lossy(&text[..count]).into_owned())
    };
    let server = s.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
    s.bind(server, &SockAddr::unix_abstract("webview_devtools_remote_7")).unwrap();
    let words = |text: String| -> Vec<String> {
        let line = text.lines().find(|l| l.contains("webview")).unwrap();
        line.split_whitespace().skip(3).map(str::to_owned).collect()
    };
    let before = words(act_as(Some(SHELL), read).unwrap());
    assert_eq!(before, ["00000000", "0001", "01", "0", "@webview_devtools_remote_7"]);
    s.listen(server, 1).unwrap();
    assert_eq!(words(act_as(Some(SHELL), read).unwrap())[0], "00010000");
    assert_eq!(read(), Err(Errno::EACCES));
    s.close(server).unwrap();
    assert_eq!(act_as(Some(SHELL), read).unwrap().lines().count(), 1);
}

#[test]
fn unix_pairs() {
    let s = session();
    let (a, b) = s.socketpair(AF_UNIX, SOCK_STREAM, 0).unwrap();
    s.write(a, b"one").unwrap();
    s.write(a, b"two").unwrap();
    let mut buf = [0; 16];
    assert_eq!(s.recvfrom(b, &mut buf, MSG_PEEK).unwrap().0, 6);
    assert_eq!(s.read(b, &mut buf[..4]).unwrap(), 4);
    assert_eq!(&buf[..4], b"onet");
    assert_eq!(s.read(b, &mut buf).unwrap(), 2);
    assert_eq!(s.recvfrom(b, &mut buf, MSG_DONTWAIT), Err(Errno::EAGAIN));
    s.shutdown(a, SHUT_WR).unwrap();
    assert_eq!(s.read(b, &mut buf).unwrap(), 0);
    assert_eq!(s.write(a, b"x"), Err(Errno::EPIPE));
    s.write(b, b"back").unwrap();
    assert_eq!(s.read(a, &mut buf).unwrap(), 4);
    s.close(b).unwrap();
    assert_eq!(s.read(a, &mut buf).unwrap(), 0);
    let (a, b) = s.socketpair(AF_UNIX, SOCK_SEQPACKET, 0).unwrap();
    s.write(a, b"first").unwrap();
    s.write(a, b"second").unwrap();
    assert_eq!(s.read(b, &mut buf).unwrap(), 5);
    let r = s.recvmsg(b, &mut buf[..3], 0).unwrap();
    assert_eq!((r.len, r.flags), (3, MSG_TRUNC));
    let (a, b) = s.socketpair(AF_UNIX, SOCK_STREAM, 0).unwrap();
    let os = s.os.clone();
    let t = std::thread::spawn(move || {
        assert_eq!(os.write(a, &vec![1; 1_000_000]).unwrap(), 1_000_000);
        os.close(a).unwrap();
    });
    let (mut sum, mut big) = (0, vec![0; 70_000]);
    loop {
        match s.read(b, &mut big).unwrap() {
            0 => break,
            n => sum += n,
        }
    }
    t.join().unwrap();
    assert_eq!(sum, 1_000_000);
}

#[test]
fn descriptors_travel_through_sockets() {
    let s = session();
    let (a, b) = s.socketpair(AF_UNIX, SOCK_STREAM, 0).unwrap();
    s.setsockopt(b, SOL_SOCKET, SO_PASSCRED, &1i32.to_le_bytes()).unwrap();
    let (r, w) = s.pipe2(0).unwrap();
    s.sendmsg(a, b"take", 0, None, &[Control::Rights(vec![w])]).unwrap();
    s.close(w).unwrap();
    let mut buf = [0; 8];
    let got = s.recvmsg(b, &mut buf, MSG_CMSG_CLOEXEC).unwrap();
    assert_eq!(got.len, 4);
    let [Control::Credentials { pid, .. }, Control::Rights(fds)] = &got.control[..] else {
        panic!("{got:?}")
    };
    assert_eq!(*pid, s.getpid());
    assert!(s.cloexec(fds[0]).unwrap());
    s.write(fds[0], b"via").unwrap();
    assert_eq!(s.read(r, &mut buf).unwrap(), 3);
    s.close(fds[0]).unwrap();
    assert_eq!(s.read(r, &mut buf).unwrap(), 0);
}

#[test]
fn things_of_the_program_travel_as_files() {
    let s = session();
    let (a, b) = s.socketpair(AF_UNIX, SOCK_STREAM, 0).unwrap();
    let thing = Arc::new(String::from("rose"));
    let file = s.open_thing("/dmabuf:", thing.clone()).unwrap();
    s.sendmsg(a, b"take", 0, None, &[Control::Rights(vec![file])]).unwrap();
    s.close(file).unwrap();
    let got = s.recvmsg(b, &mut [0; 8], 0).unwrap();
    let [Control::Rights(files)] = &got.control[..] else { panic!("{got:?}") };
    let there = s.thing_of(files[0]).unwrap().downcast::<String>().unwrap();
    assert!(Arc::ptr_eq(&there, &thing));
    drop(there);
    s.close(files[0]).unwrap();
    assert_eq!(Arc::strong_count(&thing), 1);
    assert_eq!(s.thing_of(a).err(), Some(Errno::EINVAL));
}

#[test]
fn fences_are_over() {
    let s = session();
    let (a, b) = (s.open_fence().unwrap(), s.open_fence().unwrap());
    let mut look = [PollFd { fd: a, events: POLLIN as i16, revents: 0 }];
    assert_eq!(s.poll(&mut look, None).unwrap(), 1);
    // A name, then the other file, and room for the new one.
    let mut merge = [0; 48];
    merge[32..36].copy_from_slice(&b.to_le_bytes());
    s.ioctl(a, SYNC_IOC_MERGE, 0, &mut merge).unwrap();
    let both = i32::from_le_bytes(merge[36..40].try_into().unwrap());
    let (mut info, mut part) = ([0; 56], [0u8; 80]);
    info[40] = 1;
    info[48..].copy_from_slice(&(part.as_mut_ptr() as u64).to_le_bytes());
    s.ioctl(both, SYNC_IOC_FILE_INFO, 0, &mut info).unwrap();
    assert_eq!((info[32], info[40], part[64]), (1, 1, 1));
    assert!(u64::from_le_bytes(part[72..].try_into().unwrap()) > 0);
    merge[32..36].copy_from_slice(&1000i32.to_le_bytes());
    assert_eq!(s.ioctl(a, SYNC_IOC_MERGE, 0, &mut merge), Err(Errno::EBADF));
}

#[test]
fn unix_names() {
    let s = session();
    for name in [SockAddr::unix_path(format!("{APP}/sock")), SockAddr::unix_abstract("service")] {
        let l = s.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
        let c = s.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
        assert!(matches!(s.connect(c, &name), Err(Errno::ENOENT | Errno::ECONNREFUSED)));
        s.bind(l, &name).unwrap();
        assert_eq!(s.connect(c, &name), Err(Errno::ECONNREFUSED));
        s.listen(l, 5).unwrap();
        s.connect(c, &name).unwrap();
        let (n, from) = s.accept(l, SOCK_CLOEXEC).unwrap();
        assert_eq!(from, SockAddr::Unix(UnixAddr::Unnamed));
        assert_eq!(s.getpeername(c).unwrap(), name);
        s.write(c, b"hi").unwrap();
        let mut buf = [0; 4];
        assert_eq!(s.read(n, &mut buf).unwrap(), 2);
        let second = s.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
        assert_eq!(s.bind(second, &name), Err(Errno::EADDRINUSE));
    }
    assert_eq!(s.lstat(format!("{APP}/sock")).unwrap().mode & S_IFMT, S_IFSOCK);
    let (a, b) = (s.socket(AF_UNIX, SOCK_DGRAM, 0).unwrap(), s.socket(AF_UNIX, SOCK_DGRAM, 0).unwrap());
    s.bind(b, &SockAddr::unix_abstract("d")).unwrap();
    s.bind(a, &SockAddr::unix_abstract("sender")).unwrap();
    s.sendto(a, b"datagram", 0, Some(&SockAddr::unix_abstract("d"))).unwrap();
    let mut buf = [0; 16];
    assert_eq!(s.recvfrom(b, &mut buf, 0).unwrap(), (8, Some(SockAddr::unix_abstract("sender"))));
}

#[test]
fn tcp_inside_the_session() {
    let s = session();
    let l = s.socket(AF_INET6, SOCK_STREAM, 0).unwrap();
    s.bind(l, &inet("[::]:8080")).unwrap();
    s.listen(l, 10).unwrap();
    // Another session has its own port 8080.
    let other = session();
    let l2 = other.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    other.bind(l2, &inet("127.0.0.1:8080")).unwrap();
    let os = s.os.clone();
    let server = std::thread::spawn(move || {
        let (c, from) = os.accept(l, 0).unwrap();
        let SockAddr::Inet(from) = from else { panic!() };
        assert!(from.ip().to_canonical().is_loopback());
        let mut buf = [0; 100];
        let n = os.read(c, &mut buf).unwrap();
        os.write(c, &buf[..n].to_ascii_uppercase()).unwrap();
        os.close(c).unwrap();
    });
    let c = s.socket(AF_INET, SOCK_STREAM, IPPROTO_TCP).unwrap();
    s.connect(c, &inet("127.0.0.1:8080")).unwrap();
    s.write(c, b"hello").unwrap();
    let mut buf = [0; 16];
    // The data ends where the first part ends. Nobody waits for more.
    let (mut one, mut two) = ([0; 5], [0; 5]);
    let mut parts = [IoSliceMut::new(&mut one), IoSliceMut::new(&mut two)];
    assert_eq!(s.readv(c, &mut parts), Ok(5));
    assert_eq!(&one, b"HELLO");
    assert_eq!(s.read(c, &mut buf).unwrap(), 0);
    server.join().unwrap();
    assert_eq!(s.getpeername(c).unwrap(), inet("127.0.0.1:8080"));
    let d = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    assert_eq!(s.connect(d, &inet("127.0.0.1:9")), Err(Errno::ECONNREFUSED));
    assert_eq!(s.connect(d, &inet("[::1]:9")), Err(Errno::EAFNOSUPPORT));
    assert_eq!(s.bind(d, &inet("127.0.0.1:80")), Err(Errno::EACCES));
    assert_eq!(s.bind(d, &inet("127.0.0.1:8080")), Err(Errno::EADDRINUSE));
    assert_eq!(s.bind(d, &inet("8.8.8.8:1234")), Err(Errno::EADDRNOTAVAIL));
    assert_eq!(s.read(d, &mut buf), Err(Errno::ENOTCONN));
}

#[test]
fn a_connection_without_waiting_is_on_its_way_first() {
    let s = session();
    let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.bind(l, &inet("127.0.0.1:8080")).unwrap();
    s.listen(l, 10).unwrap();
    let ready = |fd| {
        let mut p = [PollFd { fd, events: POLLOUT as i16, revents: 0 }];
        s.poll(&mut p, Some(Duration::ZERO)).unwrap();
        p[0].revents as u32
    };
    let c = s.socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    assert_eq!(s.connect(c, &inet("127.0.0.1:8080")), Err(Errno::EINPROGRESS));
    assert_eq!((ready(c), error(&s, c)), (POLLOUT, 0));
    assert_eq!(s.connect(c, &inet("127.0.0.1:8080")), Ok(()));
    assert_eq!(s.connect(c, &inet("127.0.0.1:8080")), Err(Errno::EISCONN));
    let d = s.socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    assert_eq!(s.connect(d, &inet("127.0.0.1:9")), Err(Errno::EINPROGRESS));
    assert_eq!(ready(d), POLLOUT | POLLERR | POLLHUP);
    assert_eq!(error(&s, d), Errno::ECONNREFUSED.raw());
}

#[test]
fn a_socket_that_does_not_linger_cuts_off() {
    let s = session();
    let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.bind(l, &inet("127.0.0.1:8080")).unwrap();
    s.listen(l, 10).unwrap();
    for (seconds, end) in [(5, Ok(0)), (0, Err(Errno::ECONNRESET))] {
        let c = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        s.connect(c, &inet("127.0.0.1:8080")).unwrap();
        let other = s.accept(l, 0).unwrap().0;
        let linger = [1i32.to_le_bytes(), i32::to_le_bytes(seconds)].concat();
        s.setsockopt(other, SOL_SOCKET, SO_LINGER, &linger).unwrap();
        s.write(other, b"last").unwrap();
        s.close(other).unwrap();
        let mut buf = [0; 16];
        assert_eq!(s.read(c, &mut buf), Ok(4));
        assert_eq!(s.read(c, &mut buf), end);
        s.close(c).unwrap();
    }
}

#[test]
fn time_limits_of_sockets() {
    let s = session();
    let (a, _b) = s.socketpair(AF_UNIX, SOCK_STREAM, 0).unwrap();
    let limit = [0i64.to_le_bytes(), 20_000i64.to_le_bytes()].concat();
    s.setsockopt(a, SOL_SOCKET, SO_RCVTIMEO, &limit).unwrap();
    assert_eq!(s.getsockopt(a, SOL_SOCKET, SO_RCVTIMEO).unwrap(), limit);
    let start = Instant::now();
    assert_eq!(s.read(a, &mut [0; 4]), Err(Errno::EAGAIN));
    assert!(start.elapsed() >= Duration::from_millis(20));
    assert_eq!(s.setsockopt(a, 77, 1, &[0; 4]), Err(Errno::ENOPROTOOPT));
    s.setsockopt(a, SOL_SOCKET, SO_SNDBUF, &5000i32.to_le_bytes()).unwrap();
    assert_eq!(s.getsockopt(a, SOL_SOCKET, SO_SNDBUF).unwrap(), 10_000i32.to_le_bytes());
    assert_eq!(s.getsockopt(a, SOL_SOCKET, SO_TYPE).unwrap(), SOCK_STREAM.to_le_bytes());
}

#[test]
fn udp_inside_the_session() {
    let s = session();
    let a = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    let b = s.socket(AF_INET6, SOCK_DGRAM, 0).unwrap();
    s.bind(b, &inet("[::]:0")).unwrap();
    let to = inet(&format!("127.0.0.1:{}", port(&s, b)));
    assert_eq!(s.sendto(a, b"ping", 0, Some(&to)).unwrap(), 4);
    let mut buf = [0; 16];
    let (n, from) = s.recvfrom(b, &mut buf, 0).unwrap();
    assert_eq!(n, 4);
    let from = from.unwrap();
    assert_eq!(from, inet(&format!("[::ffff:127.0.0.1]:{}", port(&s, a))));
    s.connect(b, &from).unwrap();
    s.write(b, b"pong!").unwrap();
    assert_eq!(s.recvfrom(a, &mut buf[..2], MSG_TRUNC).unwrap().0, 5);
    // A connected socket hears only its partner.
    let c = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    assert_eq!(s.sendto(c, b"stranger", 0, Some(&to)).unwrap(), 8);
    assert_eq!(s.recvfrom(b, &mut buf, MSG_DONTWAIT).unwrap_err(), Errno::EAGAIN);
    assert_eq!(s.sendto(a, b"friend", 0, Some(&to)).unwrap(), 6);
    assert_eq!(s.recvfrom(b, &mut buf, 0).unwrap().0, 6);
    assert_eq!(s.sendto(a, &[0; 65_508], 0, Some(&to)), Err(Errno::EMSGSIZE));
    assert_eq!(s.sendto(a, &[0; 65_507], 0, Some(&to)), Ok(65_507));
    // One that has a partner can shut down.
    assert_eq!((s.shutdown(b, SHUT_WR), s.shutdown(c, SHUT_WR)), (Ok(()), Err(Errno::ENOTCONN)));
    assert_eq!(s.sendto(a, b"lost", 0, Some(&inet("127.0.0.1:9"))).unwrap(), 4);
    assert_eq!(s.write(a, b"x"), Err(Errno::EDESTADDRREQ));
}

#[test]
fn shutdown_wakes_who_waits_for_a_datagram() {
    let s = session();
    let a = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    s.bind(a, &inet("127.0.0.1:0")).unwrap();
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| s.read(a, &mut [0; 8]));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(s.shutdown(a, SHUT_RDWR), Err(Errno::ENOTCONN));
        assert_eq!(waits.join().unwrap(), Ok(0));
    });
}

/// TCP cannot tell the other side that somebody stops to read. Unix sockets do.
#[test]
fn a_reader_that_stops_does_not_stop_the_writer() {
    let s = session();
    let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.bind(l, &inet("127.0.0.1:0")).unwrap();
    s.listen(l, 1).unwrap();
    let a = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.connect(a, &inet(&format!("127.0.0.1:{}", port(&s, l)))).unwrap();
    let b = s.accept(l, 0).unwrap().0;
    s.shutdown(b, SHUT_RD).unwrap();
    assert_eq!(s.read(b, &mut [0; 8]), Ok(0));
    assert_eq!(s.write(a, b"still").unwrap(), 5);

    let (a, b) = s.socketpair(AF_UNIX, SOCK_STREAM, 0).unwrap();
    s.shutdown(b, SHUT_RD).unwrap();
    assert_eq!(s.write(a, b"gone"), Err(Errno::EPIPE));
}

/// An echo server on the real network address of this computer, or `None` without a network.
fn echo(s: &Os) -> Option<SocketAddr> {
    let ip: IpAddr = s.interfaces().get(1)?.addresses.first()?.0;
    let l = TcpListener::bind((ip, 0)).ok()?;
    let at = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for c in l.incoming().take(3) {
            let mut c = c.unwrap();
            std::thread::spawn(move || {
                let mut buf = [0; 65536];
                while let Ok(n) = c.read(&mut buf) {
                    if n == 0 || c.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    Some(at)
}

fn exchange(s: &Os, c: Fd) {
    let mut buf = [0; 64];
    s.write(c, b"over the host").unwrap();
    assert_eq!(s.recvfrom(c, &mut buf[..13], MSG_WAITALL).unwrap().0, 13);
    assert_eq!(&buf[..13], b"over the host");
    // Epoll on a host socket: nothing, then something, level by level.
    let ep = s.epoll_create(0).unwrap();
    s.epoll_ctl(ep, EPOLL_CTL_ADD, c, EpollEvent { events: POLLIN, data: 5 }).unwrap();
    let mut out = [EpollEvent::default(); 2];
    assert_eq!(s.epoll_wait(ep, &mut out, Some(Duration::from_millis(10))).unwrap(), 0);
    for _ in 0..20 {
        s.write(c, b"again").unwrap();
        assert_eq!(s.epoll_wait(ep, &mut out, Some(Duration::from_secs(20))).unwrap(), 1);
        assert_eq!(out[0], EpollEvent { events: POLLIN, data: 5 });
        assert_eq!(s.recvfrom(c, &mut buf[..5], MSG_WAITALL).unwrap().0, 5);
    }
    s.shutdown(c, SHUT_WR).unwrap();
    assert_eq!(s.read(c, &mut buf).unwrap(), 0);
}

#[test]
fn tcp_through_the_host() {
    let s = session();
    let Some(at) = echo(&s) else {
        eprintln!("SKIPPED: this computer has no network address");
        return;
    };
    let c = s.socket(AF_INET6, SOCK_STREAM, 0).unwrap();
    s.setsockopt(c, IPPROTO_TCP, TCP_NODELAY, &1i32.to_le_bytes()).unwrap();
    s.connect(c, &SockAddr::Inet(at)).unwrap();
    exchange(&s, c);
    let c = s.socket(AF_INET6, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    match s.connect(c, &SockAddr::Inet(at)) {
        Err(Errno::EINPROGRESS) => {
            let mut p = [PollFd { fd: c, events: POLLOUT as i16, revents: 0 }];
            assert_eq!(s.poll(&mut p, Some(Duration::from_secs(20))).unwrap(), 1);
            assert_eq!(error(&s, c), 0);
        }
        other => other.unwrap(),
    }
    assert_eq!(s.recvfrom(c, &mut [0; 4], 0), Err(Errno::EAGAIN));
    s.fcntl(c, F_SETFL, 0).unwrap();
    exchange(&s, c);
    s.set_network_policy(NetworkPolicy::Off);
    let c = s.socket(AF_INET6, SOCK_STREAM, 0).unwrap();
    assert_eq!(s.connect(c, &SockAddr::Inet(at)), Err(Errno::ENETUNREACH));
    assert_eq!(s.resolve("example.org", AF_UNSPEC), Err(Lookup::NoData));
    assert_eq!(s.resolve("localhost", AF_UNSPEC).unwrap(), [Ipv4Addr::LOCALHOST]);
    assert_eq!(s.resolve("ip6-localhost", AF_UNSPEC).unwrap(), [Ipv6Addr::LOCALHOST]);
    assert_eq!(name_of(Ipv4Addr::LOCALHOST.into()), Some("localhost"));
    assert_eq!(name_of(Ipv6Addr::LOCALHOST.into()), Some("ip6-localhost"));
    assert_eq!(name_of([192, 0, 2, 1].into()), None);
    assert_eq!(s.interfaces().len(), 1);
}

#[test]
fn programs_reach_servers() {
    let s = session();
    let news = Arc::new(Mutex::new(vec![]));
    let heard = news.clone();
    s.set_port_sink(Box::new(move |all| heard.lock().unwrap().push(all)));
    let l = s.socket(AF_INET6, SOCK_STREAM, 0).unwrap();
    s.bind(l, &inet("[::]:0")).unwrap();
    s.listen(l, 4).unwrap();
    let own = port(&s, l);
    // The port on the computer can be another one, because other sessions and programs have ports too.
    let open = s.open_ports();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].app, own);
    let there = open[0].computer;
    let mut wait = [PollFd { fd: l, events: POLLIN as i16, revents: 0 }];
    assert_eq!(s.poll(&mut wait, Some(Duration::ZERO)).unwrap(), 0);
    let mut client = std::net::TcpStream::connect(("127.0.0.1", there)).unwrap();
    assert_eq!(s.poll(&mut wait, Some(Duration::from_secs(5))).unwrap(), 1);
    let (c, from) = s.accept(l, 0).unwrap();
    let here = client.local_addr().unwrap().port();
    assert_eq!(from, inet(&format!("[::ffff:127.0.0.1]:{here}")));
    client.write_all(b"hello").unwrap();
    let mut buf = [0; 16];
    assert_eq!(s.read(c, &mut buf).unwrap(), 5);
    s.write(c, b"back").unwrap();
    s.close(c).unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).unwrap();
    assert_eq!(answer, "back");
    // The app itself comes the short way.
    let own_client = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.connect(own_client, &inet(&format!("127.0.0.1:{own}"))).unwrap();
    s.accept(l, 0).unwrap();
    s.close(l).unwrap();
    assert_eq!(s.open_ports(), []);
    assert_eq!(*news.lock().unwrap(), [open, vec![]]);
}

#[test]
fn who_reaches_servers() {
    let s = session();
    let opens = |at: &str| {
        let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        s.bind(l, &inet(at)).unwrap();
        s.listen(l, 4).unwrap();
        let open = s.open_ports();
        s.close(l).unwrap();
        open.first().map(|port| port.computer)
    };
    assert!(opens("0.0.0.0:0").is_some());
    // What listens on the loopback address stays inside, and so does everything without a network.
    assert_eq!(opens("127.0.0.1:0"), None);
    s.set_open_ports(OpenPorts::Off);
    assert_eq!(opens("0.0.0.0:0"), None);
    s.set_open_ports(OpenPorts::Network);
    assert!(opens("0.0.0.0:0").is_some());
    s.set_network_policy(NetworkPolicy::Off);
    assert_eq!(opens("0.0.0.0:0"), None);
}

#[test]
fn only_the_network_option_opens_other_addresses() {
    let s = session();
    let Some(ip) = s.interfaces().get(1).and_then(|i| i.addresses.first().map(|a| a.0)) else {
        eprintln!("SKIPPED: this computer has no network address");
        return;
    };
    for (who, reached) in [(OpenPorts::Computer, false), (OpenPorts::Network, true)] {
        s.set_open_ports(who);
        let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        s.bind(l, &inet("0.0.0.0:0")).unwrap();
        s.listen(l, 4).unwrap();
        let to = SocketAddr::new(ip, s.open_ports()[0].computer);
        // Another program can have the port on this address, so what counts is that the session hears the client.
        let client = std::net::TcpStream::connect_timeout(&to, Duration::from_secs(5));
        let mut wait = [PollFd { fd: l, events: POLLIN as i16, revents: 0 }];
        let longest = Duration::from_millis(if reached { 5000 } else { 100 });
        assert_eq!(s.poll(&mut wait, Some(longest)).unwrap() == 1, reached, "{who:?} {client:?}");
        s.close(l).unwrap();
    }
}

#[test]
fn a_port_that_the_computer_uses() {
    let s = session();
    let taken = TcpListener::bind("0.0.0.0:0").unwrap();
    let at = format!("0.0.0.0:{}", taken.local_addr().unwrap().port());
    let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.bind(l, &inet(&at)).unwrap();
    s.listen(l, 4).unwrap();
    // Programs find it on another port.
    let own = taken.local_addr().unwrap().port();
    let [open] = s.open_ports()[..] else { panic!() };
    assert_eq!(open.app, own);
    assert_ne!(open.computer, own);
    std::net::TcpStream::connect(("127.0.0.1", open.computer)).unwrap();
    s.accept(l, 0).unwrap();
    // Inside of the session it has its own one.
    let c = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.connect(c, &inet(&at.replace("0.0.0.0", "127.0.0.1"))).unwrap();
    s.accept(l, 0).unwrap();
}

#[test]
fn udp_through_the_host() {
    let s = session();
    let Some(ip) = s.interfaces().get(1).and_then(|i| i.addresses.first().map(|a| a.0)) else {
        eprintln!("SKIPPED: this computer has no network address");
        return;
    };
    let far = UdpSocket::bind((ip, 0)).unwrap();
    far.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let to = SockAddr::Inet(far.local_addr().unwrap());
    let c = s.socket(AF_INET6, SOCK_DGRAM, 0).unwrap();
    s.sendto(c, b"out", 0, Some(&to)).unwrap();
    let mut buf = [0; 16];
    let (n, from) = far.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"out");
    far.send_to(b"answer", from).unwrap();
    let (n, from) = s.recvfrom(c, &mut buf, 0).unwrap();
    assert_eq!(&buf[..n], b"answer");
    let Some(SockAddr::Inet(from)) = from else { panic!() };
    assert_eq!(from.port(), far.local_addr().unwrap().port());
    // The same socket still hears the inside.
    let d = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    s.sendto(d, b"in", 0, Some(&inet(&format!("127.0.0.1:{}", port(&s, c))))).unwrap();
    assert_eq!(s.recvfrom(c, &mut buf, 0).unwrap().0, 2);
}

/// A proxy for one connection that answers by itself as an echo server and returns the name that it was asked for.
fn proxy(kind: ProxyKind) -> (u16, std::thread::JoinHandle<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut read = |n: usize| {
            let mut b = vec![0; n];
            c.read_exact(&mut b).unwrap();
            b
        };
        let asked;
        if kind == ProxyKind::Http {
            let mut head = vec![];
            while !head.ends_with(b"\r\n\r\n") {
                head.extend(read(1));
            }
            let head = String::from_utf8(head).unwrap();
            assert!(head.contains("Proxy-Authorization: Basic dTpw\r\n"), "{head}");
            asked = head.split(' ').nth(1).unwrap().to_owned();
            c.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        } else {
            assert_eq!(read(4), [5, 2, 0, 2]);
            c.write_all(&[5, 2]).unwrap();
            let mut read = |n: usize| {
                let mut b = vec![0; n];
                c.read_exact(&mut b).unwrap();
                b
            };
            assert_eq!(read(5), [1, 1, b'u', 1, b'p']);
            c.write_all(&[1, 0]).unwrap();
            let mut head = [0; 5];
            c.read_exact(&mut head).unwrap();
            assert_eq!(head[..4], [5, 1, 0, 3]);
            let mut name = vec![0; head[4] as usize + 2];
            c.read_exact(&mut name).unwrap();
            let p = u16::from_be_bytes([name[name.len() - 2], name[name.len() - 1]]);
            asked = format!("{}:{p}", String::from_utf8_lossy(&name[..name.len() - 2]));
            c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        }
        let mut buf = [0; 1024];
        while let Ok(n) = c.read(&mut buf) {
            if n == 0 {
                break;
            }
            c.write_all(&buf[..n]).unwrap();
        }
        asked
    });
    (port, t)
}

#[test]
fn proxies_get_names_and_carry_tcp() {
    for kind in [ProxyKind::Http, ProxyKind::Socks5] {
        let s = session();
        let (port, thread) = proxy(kind);
        let user = Some(("u".to_owned(), "p".to_owned()));
        s.set_network_policy(NetworkPolicy::Proxy(Proxy { kind, host: "127.0.0.1".into(), port, user }));
        let ip = s.resolve("Hidden.Example", AF_UNSPEC).unwrap()[0];
        assert_eq!(s.resolve("hidden.example.", AF_INET).unwrap()[0], ip);
        assert_eq!(s.resolve("hidden.example", AF_INET6), Err(Lookup::NoData));
        let c = s.socket(AF_INET6, SOCK_STREAM, 0).unwrap();
        s.connect(c, &SockAddr::Inet(SocketAddr::new(ip, 443))).unwrap();
        let SockAddr::Inet(peer) = s.getpeername(c).unwrap() else { panic!() };
        assert_eq!((peer.ip().to_canonical(), peer.port()), (ip, 443));
        // The app learns its own address in the session, never one of the computer.
        let SockAddr::Inet(own) = s.getsockname(c).unwrap() else { panic!() };
        assert_eq!(own.ip().to_canonical(), Ipv4Addr::new(192, 168, 232, 2));
        assert_ne!(own.port(), 0);
        exchange(&s, c);
        s.close(c).unwrap();
        assert_eq!(thread.join().unwrap(), "hidden.example:443");
        let u = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
        assert_eq!(s.sendto(u, b"x", 0, Some(&inet("9.9.9.9:53"))), Err(Errno::ENETUNREACH));
    }
}

/// Apps find the address of the device so. No packet leaves for that.
#[test]
fn a_target_gives_a_packet_socket_its_own_address() {
    let s = session();
    let wifi = s.interfaces().into_iter().find(|i| i.name == "wlan0");
    let Some(ip) = wifi.and_then(|i| i.addresses.into_iter().map(|a| a.0).find(IpAddr::is_ipv4)) else {
        eprintln!("skipped: this computer has no network");
        return;
    };
    let u = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    s.connect(u, &inet("192.0.2.1:9")).unwrap();
    let SockAddr::Inet(own) = s.getsockname(u).unwrap() else { panic!() };
    assert_eq!(own.ip(), ip);
    assert_ne!(own.port(), 0);
    s.connect(u, &SockAddr::Unspecified).unwrap();
    let SockAddr::Inet(own) = s.getsockname(u).unwrap() else { panic!() };
    assert!(own.ip().is_unspecified());
    s.connect(u, &inet("127.0.0.1:9")).unwrap();
    let SockAddr::Inet(own) = s.getsockname(u).unwrap() else { panic!() };
    assert!(own.ip().is_loopback());
}

#[test]
fn a_connection_through_a_proxy_has_a_port_at_once() {
    let s = session();
    let (port, thread) = proxy(ProxyKind::Http);
    let user = Some(("u".to_owned(), "p".to_owned()));
    let proxy = Proxy { kind: ProxyKind::Http, host: "127.0.0.1".into(), port, user };
    s.set_network_policy(NetworkPolicy::Proxy(proxy));
    let ip = s.resolve("hidden.example", AF_INET).unwrap()[0];
    let c = s.socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    assert_eq!(s.connect(c, &SockAddr::Inet(SocketAddr::new(ip, 443))), Err(Errno::EINPROGRESS));
    let own = s.getsockname(c).unwrap();
    let SockAddr::Inet(a) = &own else { panic!() };
    assert!(a.port() != 0 && !a.ip().is_unspecified() && !a.ip().is_loopback(), "{a}");
    let mut p = [PollFd { fd: c, events: POLLOUT as i16, revents: 0 }];
    assert_eq!(s.poll(&mut p, Some(Duration::from_secs(20))).unwrap(), 1);
    assert_eq!((p[0].revents as u32, error(&s, c)), (POLLOUT, 0));
    assert_eq!(s.getsockname(c).unwrap(), own);
    s.close(c).unwrap();
    assert_eq!(thread.join().unwrap(), "hidden.example:443");
}

#[test]
fn a_proxy_that_is_not_there() {
    let s = session();
    // The port of a client: nobody listens there, and no other test gets it meanwhile. A port that is only bound does not do,
    // because macOS gives no answer there.
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = TcpStream::connect(server.local_addr().unwrap()).unwrap();
    let port = client.local_addr().unwrap().port();
    let p = Proxy { kind: ProxyKind::Http, host: "127.0.0.1".into(), port, user: None };
    s.set_network_policy(NetworkPolicy::Proxy(p));
    let c = s.socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    match s.connect(c, &inet("198.18.0.1:80")) {
        // Linux says so at once when the refusal comes before the call ends. Then the socket has no error any more.
        Err(Errno::ECONNREFUSED) => return,
        other => assert_eq!(other, Err(Errno::EINPROGRESS)),
    }
    let mut p = [PollFd { fd: c, events: POLLOUT as i16, revents: 0 }];
    assert_eq!(s.poll(&mut p, Some(Duration::from_secs(20))).unwrap(), 1);
    assert_ne!(p[0].revents & POLLERR as i16, 0);
    assert_eq!(error(&s, c), Errno::ECONNREFUSED.raw());
}

#[test]
fn closing_ends_a_call_in_another_thread() {
    let s = session();
    let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.listen(l, 1).unwrap();
    let os = s.os.clone();
    let t = std::thread::spawn(move || os.accept(l, 0));
    std::thread::sleep(Duration::from_millis(20));
    s.shutdown(l, SHUT_RDWR).unwrap();
    assert_eq!(t.join().unwrap().unwrap_err(), Errno::EINVAL);
}

/// Asks a service of the system as the C library does it.
fn ask(s: &Os, request: &str) -> Vec<u8> {
    let fd = s.socket(AF_UNIX, SOCK_STREAM, 0).unwrap();
    s.connect(fd, &SockAddr::Unix(UnixAddr::Path(b"/dev/socket/dnsproxyd".to_vec()))).unwrap();
    s.write(fd, request.as_bytes()).unwrap();
    s.write(fd, &[0]).unwrap();
    let (mut all, mut b) = (vec![], [0; 50]);
    loop {
        match s.read(fd, &mut b).unwrap() {
            0 => break,
            n => all.extend_from_slice(&b[..n]),
        }
    }
    s.close(fd).unwrap();
    all
}

#[test]
fn the_c_library_looks_up_names() {
    let s = session();
    let a = ask(&s, "getaddrinfo 10.1.2.3 443 0 0 1 0 0");
    let word = |i: usize| u32::from_be_bytes(a[4 + 4 * i..8 + 4 * i].try_into().unwrap());
    assert_eq!(&a[..4], b"222\0");
    // One entry: more follows, flags, family, type, protocol, and an address of 16 bytes.
    assert_eq!([word(0), word(1), word(2), word(3), word(4), word(5)], [1, 0, 2, 1, 6, 16]);
    assert_eq!(&a[28..36], &[2, 0, 1, 187, 10, 1, 2, 3]);
    assert_eq!(&a[44..], &[0; 8]);
    let both = ask(&s, "getaddrinfo ^ http 1 -1 0 0 0");
    assert_eq!((&both[..4], both.len()), (&b"222\0"[..], 4 + 3 * (28 + 28) + 3 * (28 + 16) + 4));
    assert_eq!(&ask(&s, "getaddrinfo no.such.name.invalid ^ 0 0 0 0 0")[..4], b"401\0");
    let h = ask(&s, "gethostbyname 0 127.0.0.1 2");
    assert_eq!(&h[..4], b"222\0");
    assert_eq!(&h[h.len() - 12..], &[0, 0, 0, 4, 127, 0, 0, 1, 0, 0, 0, 0]);
    assert_eq!(ask(&s, "what is this"), b"500\0");
}

#[test]
fn a_question_in_the_form_of_dns_gets_an_answer() {
    let s = session();
    // The header says: number 7, one question. Then `localhost` and the kind of the record.
    let question =
        |kind: u8| [&b"\0\x07\x01\0\0\x01\0\0\0\0\0\0\x09localhost\0\0"[..], &[kind, 0, 1]].concat();
    let send = |message: &[u8]| ask(&s, &format!("resnsend 0 0 {}", BASE64_STANDARD.encode(message)));
    let a = send(&question(1));
    assert_eq!((&a[..4], &a[4..8]), (&[0; 4][..], &[0, 0, 0, 43][..]));
    assert_eq!(&a[8..20], b"\0\x07\x81\x80\0\x01\0\x01\0\0\0\0");
    assert_eq!(&a[20..35], &question(1)[12..]);
    assert_eq!(&a[35..], b"\xc0\x0c\0\x01\0\x01\0\0\0\x3c\0\x04\x7f\0\0\x01");
    // A record that the host does not know, here the one for HTTPS.
    let none = send(&question(65));
    assert_eq!((&none[..4], &none[10..16]), (&[0, 0, 0, 4][..], &b"\x81\x84\0\x01\0\0"[..]));
    assert_eq!(send(b"no question"), (-22i32).to_be_bytes());
    assert_eq!(send(&question(1)[..20]), (-22i32).to_be_bytes());
}

#[test]
fn the_log_goes_to_the_host() {
    let s = session();
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let to = seen.clone();
    s.set_log_sink(Box::new(move |l| {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        to.lock().unwrap().push((l.buffer, l.tid, l.priority, text(l.tag), text(l.text)));
    }));
    // Older libraries of the platform look for the socket before they connect.
    s.access("/dev/socket/logdw", W_OK).unwrap();
    assert_eq!(s.open("/dev/socket/logdw", O_WRONLY, 0), Err(Errno::ENXIO));
    let fd = s.socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK, 0).unwrap();
    s.connect(fd, &SockAddr::Unix(UnixAddr::Path(b"/dev/socket/logdw".to_vec()))).unwrap();
    let message = [&[0, 5, 1, 0, 0, 0, 0, 0, 0, 0, 0, 4][..], b"tag\0hello\0"].concat();
    assert_eq!(s.write(fd, &message).unwrap(), message.len());
    // Damaged messages and events are left out.
    s.write(fd, &message[..8]).unwrap();
    s.write(fd, &[&[2][..], &message[1..]].concat()).unwrap();
    assert_eq!(*seen.lock().unwrap(), [(0, 261, 4, "tag".to_owned(), "hello".to_owned())]);
}

#[test]
fn interfaces_answer_requests() {
    let s = session();
    let fd = s.socket(AF_NETLINK, SOCK_RAW | SOCK_CLOEXEC, 0).unwrap();
    // `RTM_GETADDR` for everything, with the sequence number 7.
    let request = [&20u32.to_le_bytes()[..], &[22, 0, 1, 3, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]].concat();
    assert_eq!(s.sendto(fd, &request, 0, None).unwrap(), 20);
    let mut b = [0; 100];
    let mut all = vec![];
    loop {
        let n = s.recvfrom(fd, &mut b, 0).unwrap().0;
        // Each part has whole messages.
        all.extend_from_slice(&b[..n]);
        if b[4] == 3 || all.len() > 4 && all[all.len() - 16] == 3 {
            break;
        }
    }
    let len = u32::from_le_bytes(all[..4].try_into().unwrap()) as usize;
    assert_eq!((&all[4..6], &all[8..12]), (&[20, 0][..], &[7, 0, 0, 0][..]));
    assert_eq!((&all[16..20], &all[20..24]), (&[2, 8, 0x80, 254][..], &[1, 0, 0, 0][..]));
    assert_eq!(&all[24..32], &[8, 0, 1, 0, 127, 0, 0, 1]);
    assert!(len < all.len());
    assert_eq!(s.sendto(fd, &[&request[..4], &[18], &request[5..]].concat(), 0, None), Err(Errno::EACCES));
    let udp = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    let mut r = [0; 40];
    r[..2].copy_from_slice(b"lo");
    assert_eq!(s.ioctl(udp, 0x8933, 0, &mut r).unwrap(), 0);
    assert_eq!(&r[16..20], &[1, 0, 0, 0]);
    assert_eq!(s.ioctl(udp, 0x8915, 0, &mut r).unwrap(), 0);
    assert_eq!(&r[16..24], &[2, 0, 0, 0, 127, 0, 0, 1]);
    r[..4].copy_from_slice(b"none");
    assert_eq!(s.ioctl(udp, 0x8913, 0, &mut r), Err(Errno::ENODEV));
}

/// A program sees the connection of its phone, and not that of the computer.
#[test]
fn a_session_shows_the_connection_of_its_phone() {
    let s = session();
    let own: IpAddr = "100.72.13.5".parse().unwrap();
    let name = Some("rmnet_data0".to_owned());
    s.show_connection(Connection { name, addresses: Some(vec![(own, 30)]), has_tunnel: true });
    let names: Vec<String> = s.interfaces().into_iter().map(|i| i.name).collect();
    assert_eq!(names, ["lo", "rmnet_data0", "tun0"]);
    let u = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    s.connect(u, &inet("192.0.2.1:9")).unwrap();
    let SockAddr::Inet(from) = s.getsockname(u).unwrap() else { panic!() };
    assert_eq!(from.ip(), own);
    // A server at this address, and a program that goes to it.
    let server = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.bind(server, &inet("100.72.13.5:0")).unwrap();
    s.listen(server, 1).unwrap();
    let at = s.getsockname(server).unwrap();
    let client = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.connect(client, &at).unwrap();
    assert_eq!(s.getpeername(client), Ok(at));
    let other = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    assert_eq!(s.bind(other, &inet("100.72.13.6:0")), Err(Errno::EADDRNOTAVAIL));
    s.show_connection(Connection::default());
    assert!(s.interfaces().iter().all(|i| i.name != "rmnet_data0"));
}

/// `netstat` and `ifconfig` of the command line read these. Apps may not, since Android 10.
#[test]
fn the_shell_sees_the_network_in_proc() {
    const SHELL: Actor = Actor { uid: 2000, gid: 2000, groups: &[2000] };
    let s = session();
    let given: (IpAddr, u8) = ("10.0.2.16".parse().unwrap(), 24);
    s.show_connection(Connection { addresses: Some(vec![given]), ..Connection::default() });
    let read = |name: &str| {
        let fd = s.open(&format!("/proc/net/{name}"), O_RDONLY, 0)?;
        let mut text = vec![0; 1 << 16];
        let count = s.read(fd, &mut text)?;
        s.close(fd)?;
        Ok::<_, Errno>(String::from_utf8_lossy(&text[..count]).into_owned())
    };
    let server = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.bind(server, &SockAddr::Inet("127.0.0.1:8080".parse().unwrap())).unwrap();
    s.listen(server, 1).unwrap();
    let client = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.connect(client, &SockAddr::Inet("127.0.0.1:8080".parse().unwrap())).unwrap();
    let rows = |name: &str| -> Vec<Vec<String>> {
        let text = act_as(Some(SHELL), || read(name)).unwrap();
        text.lines().skip(1).map(|line| line.split_whitespace().map(str::to_owned).collect()).collect()
    };
    let tcp = rows("tcp");
    assert_eq!(tcp.len(), 2, "{tcp:?}");
    let uid = s.getuid().to_string();
    assert_eq!(tcp[0][..4], ["0:", "0100007F:1F90", "00000000:0000", "0A"]);
    assert_eq!(tcp[0][7], uid);
    assert_eq!((tcp[1][2].as_str(), tcp[1][3].as_str()), ("0100007F:1F90", "01"));
    assert!(rows("tcp6").is_empty() && rows("udp").is_empty());
    assert_eq!(rows("route")[0][..4], ["wlan0", "0002000A", "00000000", "0001"]);
    assert_eq!(rows("route")[0][7], "00FFFFFF");
    let all = act_as(Some(SHELL), || read("if_inet6")).unwrap();
    assert_eq!(all.lines().next().unwrap(), "00000000000000000000000000000001 01 80 10 80       lo");
    let names: Vec<_> = rows("dev").into_iter().skip(1).map(|row| row[0].clone()).collect();
    assert_eq!(names, ["lo:", "wlan0:"]);
    for name in ["tcp", "tcp6", "udp", "udp6", "route", "dev", "if_inet6"] {
        assert_eq!(read(name), Err(Errno::EACCES), "{name}");
    }
}
