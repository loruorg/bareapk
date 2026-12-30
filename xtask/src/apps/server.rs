//! A small web server on this computer, for apps that need one.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::script::Page;

/// It lives until the runner ends.
pub struct Server {
    pub address: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub fn start(pages: Vec<Page>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let (seen, pages) = (Arc::clone(&requests), Arc::new(pages));
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let (seen, pages) = (Arc::clone(&seen), Arc::clone(&pages));
                std::thread::spawn(move || {
                    // An app may close a connection at any time.
                    let _ = answer(client, address, &pages, &seen);
                });
            }
        });
        Ok(Self { address, requests })
    }

    /// First line and body of every request.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

fn answer(
    mut client: TcpStream,
    address: SocketAddr,
    pages: &[Page],
    seen: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut input = BufReader::new(client.try_clone()?);
    let mut first = String::new();
    input.read_line(&mut first)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    let first = first.trim().trim_end_matches(" HTTP/1.1").to_owned();
    let mut words = first.split(' ');
    let (method, path) =
        (words.next().unwrap_or_default().to_owned(), words.next().unwrap_or_default().to_owned());
    let entry = format!("{first} {}", String::from_utf8_lossy(&body)).trim_end().to_owned();
    seen.lock().unwrap_or_else(PoisonError::into_inner).push(entry);
    // A page with a question mark in its path wants exactly this question.
    let plain = path.split('?').next().unwrap_or_default();
    let find = |path: &str| {
        let fits = |p: &&Page| p.path == path && p.method.as_ref().is_none_or(|m| *m == method);
        pages.iter().find(fits)
    };
    let page = find(&path).or_else(|| find(plain));
    let (status, mime_type, content) = match page {
        Some(page) => (page.status, page.mime_type.as_str(), super::fill(&page.content, address)),
        None => (404, "text/plain", b"no such page\n".to_vec()),
    };
    write!(
        client,
        "HTTP/1.1 {status} Status\r\nContent-Type: {mime_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        content.len()
    )?;
    if method != "HEAD" {
        client.write_all(&content)?;
    }
    client.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_pages_and_keeps_requests() {
        let page = Page {
            path: "/a".into(),
            mime_type: "text/html".into(),
            status: 200,
            content: "at {server}".into(),
            ..Page::default()
        };
        let server = Server::start(vec![page]).unwrap();
        let ask = |request: &str| {
            let mut client = TcpStream::connect(server.address).unwrap();
            client.write_all(request.as_bytes()).unwrap();
            let mut out = String::new();
            client.read_to_string(&mut out).unwrap();
            out
        };
        let out = ask("GET /a?b=1 HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(out.starts_with("HTTP/1.1 200 Status\r\nContent-Type: text/html\r\n"), "{out}");
        assert!(out.ends_with(&format!("at http://{}", server.address)), "{out}");
        assert!(ask("POST /b HTTP/1.1\r\ncontent-length: 2\r\n\r\nhi").starts_with("HTTP/1.1 404"));
        assert_eq!(server.requests(), ["GET /a?b=1", "POST /b hi"]);
    }
}
