//! The network of the device changes while pages are open. After the change nothing of them may go the old way: it would show
//! the address of the user to servers that should see that of the proxy.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_web::page::*;

use crate::book::open;

/// What has arrived at a place, one line for each connection, and again for each message on it.
type Heard = Arc<Mutex<Vec<String>>>;

/// A server that writes down everything and answers with `answer`.
fn listen(answer: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static) -> (u16, Heard) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (heard, answer) = (Heard::default(), Arc::new(answer));
    let all = heard.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let (all, answer) = (all.clone(), answer.clone());
            std::thread::spawn(move || {
                let mut block = [0; 8192];
                while let Ok(count @ 1..) = stream.read(&mut block) {
                    let text = String::from_utf8_lossy(&block[..count]).into_owned();
                    all.lock().unwrap().push(text.lines().next().unwrap_or_default().to_owned());
                    answer(&text, &mut stream);
                }
            });
        }
    });
    (port, heard)
}

/// The answer that opens a WebSocket.
fn accept_socket(request: &str) -> Option<String> {
    use base64::Engine;
    use sha1::{Digest, Sha1};
    let key = request.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))?;
    let sum = Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
    let accept = base64::prelude::BASE64_STANDARD.encode(sum);
    Some(format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    ))
}

/// A page that uses every way to a server all the time.
fn busy_page(port: u16, stun: u16) -> String {
    format!(
        "<!doctype html><title>busy</title><a id=file href='/file.bin' download>file</a><script>
        let sent = 0, socket, count = 0;
        const connect = () => {{
            socket = new WebSocket('ws://127.0.0.1:{port}/socket');
            socket.onopen = () => {{ document.title = 'open ' + ++count }};
            socket.onclose = () => setTimeout(connect, 100);
        }};
        connect();
        fetch('/endless').then(async r => {{ const reader = r.body.getReader(); while (!(await reader.read()).done); }}, () => 0);
        setInterval(() => {{
            sent++;
            fetch('/tick?' + sent, {{ cache: 'no-store' }}).catch(() => 0);
            if (socket.readyState == 1) socket.send('beat ' + sent);
            new Image().src = 'http://127.0.0.1:{port}/image?' + sent;
        }}, 40);
        const call = () => {{
            const peer = new RTCPeerConnection({{ iceServers: [{{ urls: 'stun:127.0.0.1:{stun}' }}] }});
            peer.createDataChannel('x');
            peer.createOffer().then(o => peer.setLocalDescription(o));
            setTimeout(() => peer.close(), 900);
        }};
        call(); setInterval(call, 1000);
        </script>"
    )
}

fn serve(request: &str, stream: &mut TcpStream) {
    if let Some(answer) = accept_socket(request) {
        let _ = stream.write_all(answer.as_bytes());
    } else if request.starts_with("GET /endless") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n");
        while stream.write_all(&[b'x'; 1000]).is_ok() {
            std::thread::sleep(Duration::from_millis(30));
        }
    } else if request.starts_with("GET ") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    }
}

#[test]
fn nothing_goes_the_old_way_after_a_change() {
    let (port, direct) = listen(serve);
    // It answers for every server, so that the page goes on.
    let (proxy, by_proxy) = listen(|request, stream| {
        if request.starts_with("CONNECT ") {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        } else {
            let request = request.replacen(" http://127.0.0.1:", " /", 1);
            serve(&request, stream);
        }
    });
    let stun = UdpSocket::bind("127.0.0.1:0").unwrap();
    let Some(mut s) = open(|_| {}) else { return };
    s.book.has_network.store(true, Relaxed);
    s.host.set_network(None, false).unwrap();
    let url = format!("http://127.0.0.1:{port}/page");
    s.book.file(&url, "text/html", &busy_page(port, stun.local_addr().unwrap().port()));
    s.page.load(Load::Url { url, headers: Vec::new() });
    s.wait("title open 1");
    s.until("sent > 20", "true");
    let count = |all: &Heard, word: &str| all.lock().unwrap().iter().filter(|l| l.contains(word)).count();
    for word in ["/tick", "/image", "/socket", "/endless"] {
        assert!(count(&direct, word) > 0, "{word} was never there: {:?}", direct.lock().unwrap());
    }
    assert_eq!(by_proxy.lock().unwrap().len(), 0);

    s.host.set_network(Some(format!("http://127.0.0.1:{proxy}")), false).unwrap();
    // What had arrived before is read after a moment.
    std::thread::sleep(Duration::from_millis(100));
    let before = direct.lock().unwrap().len();
    // The page is still there, and its socket is a new one.
    s.wait("title open 2");
    s.evaluate("document.getElementById('file').click()");
    s.wait("download");
    std::thread::sleep(Duration::from_secs(3));
    let late = direct.lock().unwrap()[before..].to_vec();
    assert_eq!(late, Vec::<String>::new(), "went directly after the change");
    for word in ["/tick", "/image", "CONNECT 127.0.0.1", "/file.bin"] {
        assert!(count(&by_proxy, word) > 0, "{word} is not at the proxy: {:?}", by_proxy.lock().unwrap());
    }

    s.host.set_network(None, true).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let (before, at_proxy) = (direct.lock().unwrap().len(), by_proxy.lock().unwrap().len());
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((direct.lock().unwrap().len(), by_proxy.lock().unwrap().len()), (before, at_proxy));
    assert_eq!(s.evaluate("[navigator.onLine, document.title.split(' ')[0]]"), "[false,\"open\"]");
    // Without a proxy that takes them, no packets leave at any time.
    stun.set_nonblocking(true).unwrap();
    assert!(stun.recv_from(&mut [0; 100]).is_err(), "a packet for a call went around the proxy");
}

#[test]
fn a_page_that_began_without_a_network_gets_one() {
    let (port, _) = listen(serve);
    let Some(mut s) = open(|_| {}) else { return };
    s.book.has_network.store(true, Relaxed);
    s.host.set_network(None, true).unwrap();
    let url = format!("http://127.0.0.1:{port}/page");
    s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
    s.wait(&format!("error {url} Offline"));
    // What stands there in place of the page becomes visible too, under the same address.
    s.wait(&format!("visible {url}"));
    s.host.set_network(None, false).unwrap();
    s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
    s.wait(&format!("visible {url}"));
    assert_eq!(s.evaluate("document.body.innerText"), "\"ok\"");
    assert!(
        s.host
            .set_network(Some("ftp://me:secret@far.test:1".into()), false)
            .unwrap_err()
            .contains("far.test")
    );
    s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
    s.wait(&format!("error {url} Offline"));
}

/// The relay hides from the browser why a server cannot be reached, and apps show different words for each reason.
#[test]
fn errors_keep_their_reasons() {
    let Some(mut s) = open(|_| {}) else { return };
    s.book.has_network.store(true, Relaxed);
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    for scheme in ["http", "https"] {
        let url = format!("{scheme}://127.0.0.1:{closed}/");
        s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
        s.wait(&format!("error {url} Connect net::ERR_CONNECTION_REFUSED"));
    }
    s.host.set_network(Some(format!("socks5://127.0.0.1:{closed}")), false).unwrap();
    s.page.load(Load::Url { url: "https://far.test/".into(), headers: Vec::new() });
    s.wait("error https://far.test/ Connect net::ERR_PROXY_CONNECTION_FAILED");
}
