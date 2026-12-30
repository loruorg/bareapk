//! The network of a script: a proxy that plays the servers of its pages. Nothing goes to the real network.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::{ServerConfig, ServerConnection, StreamOwned};

use super::authority::Authority;
use super::ftp::{self, Ftp};
use super::script::{Page, Scheme};

/// A name that the pages without one have. No real server can have it.
pub const HOST: &str = "server.test";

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
    requests: Mutex<Vec<String>>,
}

/// How many parts of a question such as `/list?id=7&all=1` the path of a page has. None if the path is another one, or if the
/// page wants a part that is not there.
fn parts_named(page: &str, asked: &str) -> Option<usize> {
    let split = |text: &str| -> (String, Vec<String>) {
        let (path, question) = text.split_once('?').unwrap_or((text, ""));
        (path.to_owned(), question.split('&').filter(|p| !p.is_empty()).map(str::to_owned).collect())
    };
    let ((path, wanted), (asked_path, given)) = (split(page), split(asked));
    (path == asked_path && wanted.iter().all(|part| given.contains(part))).then_some(wanted.len())
}

impl Server {
    pub fn start(pages: Vec<Page>, authority: &Authority) -> Result<Self, String> {
        let mut secure = HashMap::new();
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
        let world = Arc::new(World { pages, secure, files, requests: Mutex::default() });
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
    /// Takes the wish of a client: `CONNECT host:port`.
    fn connect(&self, mut client: TcpStream) -> std::io::Result<()> {
        client.set_read_timeout(Some(Duration::from_secs(20)))?;
        let lines = head(&mut client)?;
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
            let mut length = 0;
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line)? == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body)?;
            let mut words = first.split_whitespace();
            let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
            let entry = format!("{method} {scheme}://{host}{path} {}", String::from_utf8_lossy(&body));
            self.note(entry.trim_end().to_owned());
            let answer = self.answer(host, method, path);
            stream.get_mut().write_all(&answer)?;
            stream.get_mut().flush()?;
        }
    }

    fn answer(&self, host: &str, method: &str, path: &str) -> Vec<u8> {
        // `HEAD` asks for the page that `GET` would give.
        let wanted = if method == "HEAD" { "GET" } else { method };
        let own = || self.pages.iter().filter(|p| p.host == host && p.method == wanted);
        // The page that names the most parts of the question is the one for it.
        let page = own().filter_map(|page| Some((parts_named(&page.path, path)?, page)));
        let page = page.max_by_key(|(count, _)| *count).map(|(_, page)| page);
        let Some(page) = page else {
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
    fn a_page_can_want_parts_of_a_question() {
        assert_eq!(parts_named("/list", "/list?id=7"), Some(0));
        assert_eq!(parts_named("/list?id=7", "/list?all=1&id=7"), Some(1));
        assert_eq!(parts_named("/list?id=7", "/list?id=70"), None);
        assert_eq!(parts_named("/list", "/lists"), None);
    }

    #[test]
    fn plays_its_servers_and_keeps_requests() {
        let pages = vec![page("GET", HOST, "/a", "one"), page("POST", HOST, "/a", "two")];
        let server = Server::start(pages, &Authority::new().unwrap()).unwrap();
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
        assert!(ask("moon.example", "").starts_with("HTTP/1.1 502"));
        assert_eq!(server.requests(), ["GET http://server.test/a?b=1", "POST http://server.test/a hi"]);
    }
}
