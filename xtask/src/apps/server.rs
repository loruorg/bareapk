//! The network of a script: a proxy that plays the servers of its pages. Nothing goes to the real network.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sha1::{Digest, Sha1};

use super::authority::Authority;
use super::ftp::{self, Ftp};
use super::mail::{self, Mailbox};
use super::script::{Page, Scheme};

/// A name that the pages without one have. No real server can have it.
pub const HOST: &str = "server.test";
/// An answer takes as long as one of a near server. Some apps fail when it comes before their first frame.
const LATENCY: Duration = Duration::from_millis(40);

/// It lives until the runner ends.
pub struct Server {
    pub address: SocketAddr,
    world: Arc<World>,
}

struct World {
    pages: Vec<Page>,
    /// The hosts with `https` pages.
    secure: HashMap<String, Arc<ServerConfig>>,
    files: Ftp,
    /// The host of the mail server, and what it has.
    mailbox: Option<(String, Mailbox)>,
    requests: Mutex<Vec<String>>,
}

impl Server {
    pub fn start(pages: Vec<Page>, mailbox: Option<Mailbox>, authority: &Authority) -> Result<Self, String> {
        let mut secure = HashMap::new();
        let mailbox =
            mailbox.map(|m| (format!("mail.{}", m.address.rsplit('@').next().unwrap_or_default()), m));
        if let Some((host, _)) = &mailbox {
            secure.insert(host.clone(), authority.server(host)?);
        }
        for page in pages.iter().filter(|p| p.scheme == Scheme::Https) {
            if !secure.contains_key(&page.host) {
                secure.insert(page.host.clone(), authority.server(&page.host)?);
            }
        }
        let mut files = Ftp::default();
        let (shared, pages): (Vec<Page>, Vec<Page>) =
            pages.into_iter().partition(|p| p.scheme == Scheme::Ftp);
        for file in shared {
            files.add(&file.host, &file.path, file.content.filled(str::to_owned));
        }
        let fail = |e: std::io::Error| format!("the server: {e}");
        let listener = TcpListener::bind("127.0.0.1:0").map_err(fail)?;
        let address = listener.local_addr().map_err(fail)?;
        let world = Arc::new(World { pages, secure, files, mailbox, requests: Mutex::default() });
        let own = Arc::clone(&world);
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let world = Arc::clone(&own);
                std::thread::spawn(move || {
                    // An app may close a connection at any time.
                    let _ = world.connect(client);
                });
            }
        });
        Ok(Self { address, world })
    }

    /// Method, address and body of every request.
    pub fn requests(&self) -> Vec<String> {
        self.world.requests.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// A connection whose first bytes were read already.
struct Again {
    head: std::io::Cursor<Vec<u8>>,
    stream: TcpStream,
}

impl Read for Again {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self.head.read(buffer)? {
            0 => self.stream.read(buffer),
            count => Ok(count),
        }
    }
}

impl Write for Again {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

/// Reads lines up to an empty one, byte by byte, because what follows belongs to somebody else.
fn head(input: &mut impl Read) -> std::io::Result<Vec<String>> {
    let mut text = Vec::new();
    let mut byte = [0];
    while !text.ends_with(b"\r\n\r\n") && text.len() < 64 << 10 {
        input.read_exact(&mut byte)?;
        text.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&text).lines().map(str::to_owned).collect())
}

impl World {
    /// Takes the wish of a client: `CONNECT host:port`, or a request with a whole `http` address, as browsers send it to a proxy.
    fn connect(&self, mut client: TcpStream) -> std::io::Result<()> {
        client.set_read_timeout(Some(Duration::from_secs(20)))?;
        let lines = head(&mut client)?;
        if lines.first().is_some_and(|line| line.contains(" http://")) {
            let head = std::io::Cursor::new((lines.join("\r\n") + "\r\n").into_bytes());
            return self.serve("", "http", Again { head, stream: client });
        }
        let target =
            lines.first().and_then(|l| l.strip_prefix("CONNECT ")?.split(' ').next()).unwrap_or_default();
        let (host, port) = target.rsplit_once(':').unwrap_or((target, ""));
        let host = host.to_owned();
        let is_command = port == ftp::PORT && self.files.has(&host);
        if is_command || self.files.expects(port) {
            client.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
            if !is_command {
                self.files.take(port, client);
                return Ok(());
            }
            client.set_read_timeout(None)?;
            return self.files.serve(&host, client, |request| self.note(request));
        }
        if let Some((own, mailbox)) = &self.mailbox
            && let Some((protocol, is_secure)) = mail::protocol(port).filter(|_| *own == host)
        {
            client.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
            let keep = |letter| self.note(letter);
            return match self.secure.get(&host).filter(|_| is_secure) {
                Some(config) => {
                    let connection = ServerConnection::new(config.clone()).map_err(std::io::Error::other)?;
                    mailbox.serve(protocol, StreamOwned::new(connection, client), keep)
                }
                None => mailbox.serve(protocol, client, keep),
            };
        }
        if !self.pages.iter().any(|p| p.host == host) {
            return client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
        }
        let secure = self.secure.get(&host).filter(|_| port == "443").cloned();
        client.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
        match secure {
            Some(config) => {
                let connection = ServerConnection::new(config).map_err(std::io::Error::other)?;
                self.serve(&host, "https", StreamOwned::new(connection, client))
            }
            None => self.serve(&host, "http", client),
        }
    }

    fn note(&self, request: String) {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).push(request);
    }

    /// Answers requests until the client closes the connection.
    fn serve(&self, host: &str, scheme: &str, stream: impl Read + Write) -> std::io::Result<()> {
        let mut stream = BufReader::new(stream);
        loop {
            let mut first = String::new();
            if stream.read_line(&mut first)? == 0 {
                return Ok(());
            }
            let (mut length, mut socket_key) = (0, None);
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line)? == 0 || line.trim().is_empty() {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap_or_default();
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.trim().parse().unwrap_or(0),
                    "sec-websocket-key" => socket_key = Some(value.trim().to_owned()),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body)?;
            let mut words = first.split_whitespace();
            let (method, target) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
            let (host, path) = match target.strip_prefix("http://") {
                Some(rest) => rest.split_at(rest.find('/').unwrap_or(rest.len())),
                None => (host, target),
            };
            let entry = format!("{method} {scheme}://{host}{path} {}", String::from_utf8_lossy(&body));
            self.note(entry.trim_end().to_owned());
            if let Some(key) = socket_key
                && let Some(page) = self.page(host, method, path).filter(|p| p.is_socket)
            {
                return talk(stream, &key, &String::from_utf8_lossy(&page.content.filled(str::to_owned)));
            }
            let answer = self.answer(host, method, path);
            let late = self.page(host, method, path).map_or(Duration::ZERO, |p| p.late);
            std::thread::sleep(LATENCY + late);
            stream.get_mut().write_all(&answer)?;
            stream.get_mut().flush()?;
        }
    }

    fn page(&self, host: &str, method: &str, path: &str) -> Option<&Page> {
        // `HEAD` asks for the page that `GET` would give.
        let wanted = if method == "HEAD" { "GET" } else { method };
        let own = || self.pages.iter().filter(|p| p.host == host && p.method == wanted);
        // A page with a question in its path wants a request that has each part of it.
        let (plain, question) = path.split_once('?').unwrap_or((path, ""));
        let has = |part: &str| question.split('&').any(|p| p == part);
        let asks =
            |p: &&Page| p.path.split_once('?').is_some_and(|(at, q)| at == plain && q.split('&').all(has));
        own().find(asks).or_else(|| own().find(|p| p.path == plain))
    }

    fn answer(&self, host: &str, method: &str, path: &str) -> Vec<u8> {
        if !self.pages.iter().any(|p| p.host == host) {
            return b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        let Some(page) = self.page(host, method, path) else {
            return b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec();
        };
        let content = page.content.filled(str::to_owned);
        let mut out = format!(
            "HTTP/1.1 {} Page\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
            page.status,
            page.mime_type,
            content.len()
        );
        page.headers.iter().for_each(|header| out += &format!("{header}\r\n"));
        out += "\r\n";
        let mut out = out.into_bytes();
        if method != "HEAD" {
            out.extend(content);
        }
        out
    }
}

/// Opens a WebSocket, sends the messages, and stays until the app closes it.
fn talk(mut stream: BufReader<impl Read + Write>, key: &str, messages: &str) -> std::io::Result<()> {
    // Number that the protocol adds to each key.
    const ADDED: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    /// First byte of a message with text that is complete.
    const TEXT: u8 = 0x81;
    let accept = STANDARD.encode(Sha1::digest(format!("{key}{ADDED}")));
    let output = stream.get_mut();
    write!(
        output,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    for message in messages.lines() {
        output.write_all(&[TEXT])?;
        match u8::try_from(message.len()).ok().filter(|n| *n < 126) {
            Some(short) => output.write_all(&[short])?,
            None => {
                output.write_all(&[126])?;
                output.write_all(&u16::try_from(message.len()).unwrap_or(u16::MAX).to_be_bytes())?;
            }
        }
        output.write_all(message.as_bytes())?;
    }
    output.flush()?;
    // What the app says has no meaning here.
    std::io::copy(&mut stream, &mut std::io::sink()).map(drop)
}

#[cfg(test)]
mod tests {
    use super::super::script::Content;
    use super::*;

    fn page(method: &str, host: &str, path: &str, content: &str) -> Page {
        Page {
            method: method.into(),
            host: host.into(),
            path: path.into(),
            mime_type: "text/html".into(),
            status: 200,
            content: Content::Text(content.into()),
            ..Page::default()
        }
    }

    #[test]
    fn plays_its_servers_and_keeps_requests() {
        let talk = Page { is_socket: true, ..page("GET", HOST, "/talk", "") };
        let pages = vec![
            page("GET", HOST, "/a", "one"),
            page("POST", HOST, "/a", "two"),
            page("GET", HOST, "/a?page=2", "three"),
            talk,
        ];
        let server = Server::start(pages, None, &Authority::new().unwrap()).unwrap();
        let ask = |host: &str, request: &str| {
            let mut client = TcpStream::connect(server.address).unwrap();
            client.write_all(format!("CONNECT {host}:80 HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
            let first = head(&mut client).unwrap().remove(0);
            client.write_all(request.as_bytes()).unwrap();
            client.shutdown(std::net::Shutdown::Write).unwrap();
            let mut out = String::new();
            let _ = client.read_to_string(&mut out);
            format!("{first}\n{out}")
        };
        let both = "GET /a?b=1 HTTP/1.1\r\nHost: x\r\n\r\nPOST /a HTTP/1.1\r\ncontent-length: 2\r\n\r\nhi";
        let out = ask(HOST, both);
        assert!(out.starts_with("HTTP/1.1 200 OK\nHTTP/1.1 200 Page\r\nContent-Type: text/html"), "{out}");
        assert!(out.contains("\r\n\r\none") && out.ends_with("\r\n\r\ntwo"), "{out}");
        let out = ask(HOST, "GET /a?page=2&size=5 HTTP/1.1\r\n\r\nGET /a?page=22 HTTP/1.1\r\n\r\n");
        assert!(out.contains("\r\n\r\nthreeHTTP") && out.ends_with("\r\n\r\none"), "{out}");
        assert!(ask("moon.example", "").starts_with("HTTP/1.1 502"));
        let browser = |url: &str| {
            let mut client = TcpStream::connect(server.address).unwrap();
            client.write_all(format!("GET {url} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
            client.shutdown(std::net::Shutdown::Write).unwrap();
            let mut out = String::new();
            let _ = client.read_to_string(&mut out);
            out
        };
        assert!(browser("http://server.test/a").ends_with("\r\n\r\none"));
        assert!(browser("http://moon.example/a").starts_with("HTTP/1.1 502"));
        // The example of RFC 6455.
        let key = "GET /talk HTTP/1.1\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        let out = ask(HOST, key);
        assert!(out.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"), "{out}");
        assert_eq!(server.requests()[..2], ["GET http://server.test/a?b=1", "POST http://server.test/a hi"]);
    }
}
