use std::sync::mpsc::{Receiver, channel};

use super::*;
use crate::browser::proxy::{Kind, Proxy};

const SECOND: Duration = Duration::from_secs(1);

/// A server that tells what it hears, and says something in return to each connection.
fn listen(answer: &'static str) -> (u16, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tell, told) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let tell = tell.clone();
            std::thread::spawn(move || {
                let mut block = [0; 4096];
                let mut is_first = true;
                while let Ok(count @ 1..) = Stream::read(&stream, &mut block) {
                    let _ = tell.send(String::from_utf8_lossy(&block[..count]).into_owned());
                    if std::mem::take(&mut is_first) {
                        let _ = write_all(&stream, answer.as_bytes());
                    }
                }
            });
        }
    });
    (port, told)
}

/// Sends a request to the relay as a browser does, and gives the connection.
fn ask(relay: &Relay, line: &str) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port().unwrap())).unwrap();
    let login = &relay.shared.login;
    write_all(
        &stream,
        format!("{line} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: {login}\r\n\r\n").as_bytes(),
    )
    .unwrap();
    stream.set_read_timeout(Some(20 * SECOND)).unwrap();
    stream
}

fn all(mut stream: TcpStream) -> String {
    let mut text = Vec::new();
    // A connection that was cut can end with an error.
    let _ = stream.read_to_end(&mut text);
    String::from_utf8(text).unwrap()
}

fn proxy(port: u16) -> Way {
    let login = Some(("me".into(), "word".into()));
    Way::Proxy(Proxy { kind: Kind::Http, host: "127.0.0.1".into(), port, login })
}

const OK: &str = "HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nContent-Length: 2\r\n\r\nhi";

#[test]
fn servers_hear_nothing_of_the_relay() {
    let (port, told) = listen(OK);
    let relay = Relay::new(Way::Direct);
    let mut stream = ask(&relay, &format!("GET http://127.0.0.1:{port}/a?b=1"));
    let mut text = [0; 200];
    let mut answer = String::new();
    while !answer.ends_with("hi") {
        let count = Read::read(&mut stream, &mut text).unwrap();
        answer.push_str(&String::from_utf8_lossy(&text[..count]));
    }
    assert_eq!(answer, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi");
    let heard = told.recv_timeout(20 * SECOND).unwrap();
    assert_eq!(heard, "GET /a?b=1 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
}

#[test]
fn others_need_the_password() {
    let (port, told) = listen(OK);
    let relay = Relay::new(Way::Direct);
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port().unwrap())).unwrap();
    let text =
        format!("POST http://127.0.0.1:{port}/ HTTP/1.1\r\nProxy-Authorization: Basic eDp5\r\n\r\nbody");
    write_all(&stream, text.as_bytes()).unwrap();
    assert!(all(stream).starts_with("HTTP/1.1 407 "));
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port().unwrap())).unwrap();
    write_all(&stream, b"GET / HTTP/1.1\r\n\r\n").unwrap();
    assert!(all(stream).starts_with("HTTP/1.1 400 "));
    assert!(all(ask(&relay, &format!("GET {DOOR}"))).starts_with("HTTP/1.1 204 "));
    assert!(told.try_recv().is_err());
}

#[test]
fn a_change_cuts_the_old_way() {
    let (direct, heard) = listen("first");
    let (other, by_proxy) = listen("HTTP/1.1 200 OK\r\n\r\n");
    let relay = Relay::new(Way::Direct);
    let open = |relay: &Relay| {
        let stream = ask(relay, &format!("CONNECT 127.0.0.1:{direct}"));
        let mut answer = [0; 39];
        (&stream).read_exact(&mut answer).unwrap();
        assert!(answer.starts_with(b"HTTP/1.1 200 "));
        stream
    };
    let lines: Vec<_> = (0..5).map(|_| open(&relay)).collect();
    for line in &lines {
        write_all(line, b"hello").unwrap();
        assert_eq!(heard.recv_timeout(20 * SECOND).unwrap(), "hello");
    }
    relay.change(proxy(other)).unwrap();
    for line in lines {
        // The system can take this before it hears of the end.
        let _ = write_all(&line, b"late");
        assert_eq!(all(line).trim_start_matches("first"), "");
    }
    let line = open(&relay);
    let order = by_proxy.recv_timeout(20 * SECOND).unwrap();
    // `me:word`
    let login = "Proxy-Authorization: Basic bWU6d29yZA==";
    assert_eq!(
        order,
        format!("CONNECT 127.0.0.1:{direct} HTTP/1.1\r\nHost: 127.0.0.1:{direct}\r\n{login}\r\n\r\n")
    );
    write_all(&line, b"inside").unwrap();
    assert_eq!(by_proxy.recv_timeout(20 * SECOND).unwrap(), "inside");
    drop(ask(&relay, "GET http://far.test/page"));
    let page = by_proxy.recv_timeout(20 * SECOND).unwrap();
    assert_eq!(
        page,
        format!("GET http://far.test/page HTTP/1.1\r\nHost: x\r\n{login}\r\nConnection: close\r\n\r\n")
    );
    relay.change(Way::Off).unwrap();
    assert_eq!(all(line), "");
    assert!(all(ask(&relay, "CONNECT far.test:443")).starts_with("HTTP/1.1 502 "));
    let reason = relay.reason("https://far.test/", "net::ERR_TUNNEL_CONNECTION_FAILED");
    assert_eq!(reason, Some("net::ERR_INTERNET_DISCONNECTED"));
    assert_eq!(relay.reason("https://far.test/", "net::ERR_CERT_DATE_INVALID"), None);
    assert!(heard.recv_timeout(SECOND).is_err(), "something went directly after the change");
}

#[test]
fn makers_of_browsers_wait_for_a_page() {
    let (port, told) = listen("HTTP/1.1 200 OK\r\n\r\n");
    let relay = Relay::new(proxy(port));
    assert!(all(ask(&relay, "CONNECT update.googleapis.com:443")).starts_with("HTTP/1.1 502 "));
    assert!(all(ask(&relay, "GET http://edge.microsoft.com/a")).starts_with("HTTP/1.1 502 "));
    assert!(told.try_recv().is_err());
    relay.want("https://update.googleapis.com/x");
    let line = ask(&relay, "CONNECT update.googleapis.com:443");
    assert!(told.recv_timeout(20 * SECOND).unwrap().starts_with("CONNECT update.googleapis.com:443 "));
    drop(line);
}

/// The threads of a connection end with it, also when the server still waits for more.
#[test]
fn a_connection_leaves_no_thread() {
    let (port, told) = listen("hello");
    let relay = Relay::new(Way::Direct);
    let lines: Vec<_> = (0..20)
        .map(|_| {
            let line = ask(&relay, &format!("CONNECT 127.0.0.1:{port}"));
            write_all(&line, b"one").unwrap();
            told.recv_timeout(20 * SECOND).unwrap();
            line
        })
        .collect();
    assert_eq!(relay.shared.lines.lock().open.len(), 20);
    // The browser goes, and the server says nothing to that.
    drop(lines);
    let end = Instant::now() + 20 * SECOND;
    while !relay.shared.lines.lock().open.is_empty() {
        assert!(Instant::now() < end, "{} connections are still there", relay.shared.lines.lock().open.len());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The browser leaves a redirect as soon as it knows the new address. The server does not notice that, but it cannot hold the
/// connection for ever.
#[test]
fn a_server_ends_its_redirect() {
    const HEAD: &[u8] =
        b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /b\r\nTransfer-Encoding: chunked\r\n\r\n";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (leave, left) = channel::<()>();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        assert!(Stream::read(&stream, &mut [0; 4096]).unwrap() > 0);
        write_all(&stream, HEAD).unwrap();
        left.recv().unwrap();
        for part in ["1\r\na\r\n", "1\r\nb\r\n", "1\r\nc\r\n", "0\r\n\r\n"] {
            std::thread::sleep(Duration::from_millis(100));
            write_all(&stream, part.as_bytes()).unwrap();
        }
        stream
    });
    let relay = Relay::new(Way::Direct);
    let line = ask(&relay, &format!("GET http://127.0.0.1:{port}/a"));
    let (head, _) = read_head(&line, Vec::new()).unwrap().unwrap();
    assert!(head.starts_with(b"HTTP/1.1 307 "));
    drop(line);
    leave.send(()).unwrap();
    // It has said all, and keeps the connection open.
    let _stream = server.join().unwrap();
    let end = Instant::now() + 20 * SECOND;
    while !relay.shared.lines.lock().open.is_empty() {
        assert!(Instant::now() < end, "the connection is still there");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A proxy that takes the connection and then says nothing holds up nobody.
#[test]
fn a_change_does_not_wait_for_a_silent_proxy() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = Relay::new(proxy(silent.local_addr().unwrap().port()));
    let line = ask(&relay, "CONNECT far.test:443");
    let _taken = silent.accept().unwrap();
    let start = Instant::now();
    relay.change(Way::Off).unwrap();
    assert!(start.elapsed() < SECOND, "{:?}", start.elapsed());
    assert!(all(line).starts_with("HTTP/1.1 502 "));
}

/// The browser would take the question of that proxy for one of the relay, and answer with the password of the relay.
#[test]
fn a_proxy_that_wants_another_name_is_no_way() {
    let (port, _told) = listen("HTTP/1.1 407 No\r\nProxy-Authenticate: Basic realm=\"p\"\r\n\r\n");
    let relay = Relay::new(proxy(port));
    assert_eq!(all(ask(&relay, "GET http://far.test/")), "");
    assert_eq!(
        relay.reason("http://far.test/", "net::ERR_EMPTY_RESPONSE"),
        Some("net::ERR_PROXY_CONNECTION_FAILED")
    );
    assert!(all(ask(&relay, "CONNECT far.test:443")).starts_with("HTTP/1.1 502 "));
}

#[test]
fn socks_proxies_get_the_name_and_the_password() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let read = |count: usize| {
            let mut bytes = vec![0; count];
            (&stream).read_exact(&mut bytes).unwrap();
            bytes
        };
        assert_eq!(read(4), [5, 2, 0, 2]);
        write_all(&stream, &[5, 2]).unwrap();
        assert_eq!(read(9), b"\x01\x02me\x04word");
        write_all(&stream, &[1, 0]).unwrap();
        assert_eq!(read(15), b"\x05\x01\x00\x03\x08far.test\x01\xbb");
        write_all(&stream, &[5, 0, 0, 1, 1, 2, 3, 4, 0, 9]).unwrap();
        write_all(&stream, b"through").unwrap();
    });
    let Way::Proxy(way) = proxy(port) else { unreachable!() };
    let relay = Relay::new(Way::Proxy(Proxy { kind: Kind::Socks5, ..way }));
    let text = all(ask(&relay, "CONNECT far.test:443"));
    server.join().unwrap();
    assert!(text.starts_with("HTTP/1.1 200 ") && text.ends_with("\r\n\r\nthrough"), "{text}");
}

#[test]
fn the_device_answers_for_itself() {
    struct Device(u16);
    impl Loopback for Device {
        fn connect(&self, port: u16) -> Option<Arc<dyn Stream>> {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.0)).unwrap();
            (port == 4711).then(|| Arc::new(stream) as Arc<dyn Stream>)
        }
        fn is_open(&self, port: u16) -> bool {
            port == 4711
        }
    }
    let (port, told) = listen(OK);
    let relay = Relay::new(Way::Off);
    relay.set_device(Arc::new(Device(port)));
    let line = ask(&relay, "GET http://localhost:4711/x");
    assert!(told.recv_timeout(20 * SECOND).unwrap().starts_with("GET /x HTTP/1.1\r\n"));
    // It has nothing to do with the network.
    relay.change(Way::Direct).unwrap();
    let mut answer = [0; 15];
    (&line).read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"HTTP/1.1 200 OK");
    assert!(all(ask(&relay, "CONNECT [::1]:4712")).starts_with("HTTP/1.1 502 "));
    assert_eq!(relay.reason("wss://[::1]:4712/", "ERR_TUNNEL_CONNECTION_FAILED"), Some(REFUSED));
}
