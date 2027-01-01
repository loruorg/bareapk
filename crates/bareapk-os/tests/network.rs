//! The network of a session changes while connections are open. All of them end, as on a phone, and nothing goes the old way
//! after that.

mod common;

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::sync::mpsc::channel;
use std::time::Duration;

use bareapk_os::abi::*;
use bareapk_os::{Actor, Child, Errno, Fd, NetworkPolicy, Os, PollFd, Proxy, ProxyKind, SockAddr, act_as};
use common::session;

/// The address of this computer in the network. A session reaches it only through the host.
fn own_address(os: &Os) -> Option<IpAddr> {
    let all = os.interfaces().into_iter().flat_map(|i| i.addresses);
    let found = all.map(|(ip, _)| ip).find(|ip| ip.is_ipv4() && !ip.is_loopback());
    if found.is_none() {
        eprintln!("SKIPPED: this computer has no network address");
    }
    found
}

fn error(os: &Os, fd: Fd) -> i32 {
    i32::from_le_bytes(os.getsockopt(fd, SOL_SOCKET, SO_ERROR).unwrap().try_into().unwrap())
}

#[test]
fn a_change_ends_what_is_open() {
    let s = session();
    let Some(ip) = own_address(&s) else { return };
    let server = TcpListener::bind((ip, 0)).unwrap();
    let packets = UdpSocket::bind((ip, 0)).unwrap();
    let at = |to: SocketAddr| SockAddr::Inet(to);
    let connect = || {
        let c = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        s.connect(c, &at(server.local_addr().unwrap())).unwrap();
        (c, server.accept().unwrap().0)
    };
    let (read, mut read_there) = connect();
    // Some systems refuse every setting of a connection that was cut.
    read_there.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let (write, _write_there) = connect();
    let (polled, _polled_there) = connect();
    read_there.write_all(b"hello").unwrap();
    let mut block = [0; 16];
    assert_eq!(s.read(read, &mut block).unwrap(), 5);
    let udp = s.socket(AF_INET, SOCK_DGRAM, 0).unwrap();
    s.connect(udp, &at(packets.local_addr().unwrap())).unwrap();
    s.write(udp, b"one").unwrap();
    assert_eq!(packets.recv(&mut block).unwrap(), 3);
    // Nobody has an address of this network, so it stays on its way, if the computer has a way there at all.
    let begun = s.socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    let is_begun = s.connect(begun, &at("192.0.2.1:9".parse().unwrap())) == Err(Errno::EINPROGRESS);

    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let (host, port) = ("127.0.0.1".to_owned(), proxy.local_addr().unwrap().port());
    let (tell, told) = channel();
    let os = s.os.clone();
    let reader = std::thread::spawn(move || {
        tell.send(()).unwrap();
        os.read(read, &mut [0; 16])
    });
    told.recv().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    s.set_network_policy(NetworkPolicy::Proxy(Proxy { kind: ProxyKind::Http, host, port, user: None }));

    // Everybody hears it once. After that the connection is at its end.
    assert_eq!(reader.join().unwrap(), Err(Errno::ECONNABORTED));
    assert_eq!(s.read(read, &mut block), Ok(0));
    assert_eq!(s.write(write, b"late"), Err(Errno::ECONNABORTED));
    assert_eq!(s.write(write, b"late"), Err(Errno::EPIPE));
    let mut p = [PollFd { fd: polled, events: POLLIN as i16, revents: 0 }];
    assert_eq!(s.poll(&mut p, Some(Duration::from_secs(20))).unwrap(), 1);
    assert_ne!(p[0].revents & POLLERR as i16, 0);
    assert_eq!(error(&s, polled), Errno::ECONNABORTED.raw());
    if is_begun {
        assert_eq!(error(&s, begun), Errno::ECONNABORTED.raw());
    }
    assert_eq!(s.write(udp, b"late"), Err(Errno::ECONNABORTED));
    assert_eq!(s.write(udp, b"late"), Err(Errno::ENETUNREACH));
    // It was cut, so the server can hear of an error in place of the end.
    assert!(!matches!(read_there.read(&mut block), Ok(1..)));

    // The same server is behind the proxy now.
    let os = s.os.clone();
    let to = server.local_addr().unwrap();
    let next = std::thread::spawn(move || {
        let c = os.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        os.connect(c, &SockAddr::Inet(to))
    });
    let (mut asked, _) = proxy.accept().unwrap();
    let count = asked.read(&mut [0; 200]).unwrap();
    assert!(count > 0);
    asked.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
    assert_eq!(next.join().unwrap(), Ok(()));
    server.set_nonblocking(true).unwrap();
    assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    packets.set_nonblocking(true).unwrap();
    assert_eq!(packets.recv(&mut block).unwrap_err().kind(), ErrorKind::WouldBlock);
}

/// The proxy of before must not hear of a server that the app wants after the change, or a moment before it.
#[test]
fn a_change_stops_the_talk_with_a_proxy() {
    let s = session();
    let old = TcpListener::bind("127.0.0.1:0").unwrap();
    let (host, port) = ("127.0.0.1".to_owned(), old.local_addr().unwrap().port());
    s.set_network_policy(NetworkPolicy::Proxy(Proxy { kind: ProxyKind::Http, host, port, user: None }));
    let c = s.socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0).unwrap();
    let to = SockAddr::Inet("198.18.0.9:443".parse().unwrap());
    assert_eq!(s.connect(c, &to), Err(Errno::EINPROGRESS));
    let (mut asked, _) = old.accept().unwrap();
    s.set_network_policy(NetworkPolicy::Off);
    assert_eq!(error(&s, c), Errno::ECONNABORTED.raw());
    // The answer comes too late and changes nothing.
    let _ = asked.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.write(c, b"late"), Err(Errno::EPIPE));
    assert_eq!(s.connect(c, &to), Err(Errno::ENETUNREACH));
}

/// Connections inside of the session have nothing to do with the network.
#[test]
fn a_change_leaves_the_device_alone() {
    let s = session();
    let l = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    s.listen(l, 1).unwrap();
    let c = s.socket(AF_INET, SOCK_STREAM, 0).unwrap();
    let SockAddr::Inet(at) = s.getsockname(l).unwrap() else { panic!("a server has an address") };
    s.connect(c, &SockAddr::Inet(SocketAddr::new([127, 0, 0, 1].into(), at.port()))).unwrap();
    let (other, _) = s.accept(l, 0).unwrap();
    s.set_network_policy(NetworkPolicy::Off);
    s.write(c, b"still").unwrap();
    let mut block = [0; 9];
    assert_eq!((s.read(other, &mut block).unwrap(), &block[..5]), (5, &b"still"[..]));
}

#[test]
fn the_permission_of_the_app_is_not_for_the_command_line() {
    let s = session();
    let shell = Actor { uid: 2000, gid: 2000, groups: &[] };
    let open = |os: &Os| os.socket(AF_INET, SOCK_STREAM, 0).map(|fd| os.close(fd).unwrap());
    let child = |user| s.child(Child { folder: "/".into(), user, ..Child::default() }).unwrap();
    let ((tool, _end), (own, _last)) = (child(Some(shell)), child(None));
    s.forbid_internet(true);
    assert_eq!((open(&s), open(&own)), (Err(Errno::EPERM), Err(Errno::EPERM)));
    assert_eq!((open(&tool), act_as(Some(shell), || open(&s))), (Ok(()), Ok(())));
    s.forbid_internet(false);
    assert_eq!((open(&s), open(&own)), (Ok(()), Ok(())));
}
