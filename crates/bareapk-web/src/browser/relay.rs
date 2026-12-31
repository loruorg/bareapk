//! The only way of the browser to servers. A browser takes its proxy at the start and keeps it, but the network of the device
//! changes. So its proxy is always this relay, on a port of 127.0.0.1 that wants a password, and the relay knows the way of
//! the moment. A change cuts all connections of the old way before it is over.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::{Condvar, Mutex};
use polling::Poller;

use super::loopback::{Loopback, Stream};
use super::makers::Wanted;
use super::way::{Guard, REFUSED, Way, Words};
use crate::url::{host_and_port, is_loopback};

/// The name that the browser says to the relay.
const NAME: &str = "bareapk";
/// The browser asks this address before the first page. After that it says who it is without a question, also for a
/// WebSocket, for which it would not ask the embedder.
pub(super) const DOOR: &str = "http://door.bareapk.invalid/";
const DOOR_HOST: &str = "door.bareapk.invalid";
/// The browser opens connections before it needs them, so the first bytes may take long.
const PATIENCE: Duration = Duration::from_secs(60);
/// Requests can have very long cookies and addresses.
const LONGEST_HEAD: usize = 1 << 20;
/// Many connections are open at the same time and do nothing.
const BLOCK: usize = 16 << 10;
/// After a redirect the browser goes to the new address at once. The server gets so much time to say the rest of its answer, as
/// from a browser that keeps the connection. Otherwise it would write to nobody and fail.
const REST: Duration = Duration::from_secs(5);
/// And the rest may have so many bytes.
const LONGEST_REST: usize = 16 << 10;
/// How long the end of the old connections may take.
const CHANGE: Duration = Duration::from_secs(2);
/// The reason for a failure is asked for soon after it.
const REASONS: Duration = Duration::from_secs(60);

pub(super) struct Relay {
    port: Mutex<Option<u16>>,
    word: String,
    shared: Arc<Shared>,
}

struct Shared {
    /// The value of the header with the name and the password.
    login: String,
    lines: Mutex<Lines>,
    /// A connection has gone.
    gone: Condvar,
    device: Mutex<Option<Arc<dyn Loopback>>>,
    wanted: Wanted,
    /// Why the last connection to a server failed. The browser hears only that there is none.
    failures: Mutex<HashMap<String, (Words, Instant)>>,
}

struct Lines {
    way: Way,
    /// Grows with each change of the way.
    age: u64,
    open: HashMap<u64, (u64, Line)>,
    has_ended: bool,
}

/// What a thread does for the browser, as far as a change must end it.
enum Line {
    /// It looks up a name. It asks again before it does anything else.
    Asking,
    Connecting(Arc<Poller>),
    Open {
        browser: Arc<TcpStream>,
        server: Arc<TcpStream>,
    },
}

impl Line {
    fn cut(&self) {
        match self {
            Line::Asking => {}
            // Without the message it ends a moment later, with its own time.
            Line::Connecting(poller) => drop(poller.notify()),
            Line::Open { browser, server } => {
                // What the system has not sent yet must not leave either.
                let _ = socket2::SockRef::from(&**server).set_linger(Some(Duration::ZERO));
                server.end();
                browser.end();
            }
        }
    }
}

/// The right of one thread to use the way as it was when the thread began.
struct Ticket<'a> {
    shared: &'a Shared,
    number: u64,
    age: u64,
}

impl Ticket<'_> {
    fn put(&self, line: Line) -> bool {
        let mut lines = self.shared.lines.lock();
        let is_valid = lines.age == self.age && !lines.has_ended;
        if is_valid {
            lines.open.insert(self.number, (self.age, line));
        }
        is_valid
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.shared.lines.lock().open.remove(&self.number);
        self.shared.gone.notify_all();
    }
}

impl Guard for Ticket<'_> {
    fn begins(&self, poller: &Arc<Poller>) -> bool {
        self.put(Line::Connecting(poller.clone()))
    }

    fn holds(&self, stream: &Arc<TcpStream>) -> bool {
        // Nobody of the browser waits for it before it is open.
        self.put(Line::Open { browser: stream.clone(), server: stream.clone() })
    }

    fn is_stopped(&self) -> bool {
        let lines = self.shared.lines.lock();
        lines.age != self.age || lines.has_ended
    }
}

impl Relay {
    pub fn new(way: Way) -> Relay {
        let mut bytes = [0; 24];
        // Without a password nobody could use the port, so a system without random numbers has no pages from the network.
        let word = getrandom::fill(&mut bytes).map(|()| BASE64_STANDARD.encode(bytes)).unwrap_or_default();
        let login = format!("Basic {}", BASE64_STANDARD.encode(format!("{NAME}:{word}")));
        let lines = Lines { way, age: 0, open: HashMap::new(), has_ended: false };
        let shared = Shared {
            login,
            lines: Mutex::new(lines),
            gone: Condvar::new(),
            device: Mutex::default(),
            wanted: Wanted::default(),
            failures: Mutex::default(),
        };
        Relay { port: Mutex::default(), word, shared: Arc::new(shared) }
    }

    /// The name and the password for the browser.
    pub fn login(&self) -> (String, String) {
        (NAME.to_owned(), self.word.clone())
    }

    pub fn set_device(&self, device: Arc<dyn Loopback>) {
        *self.shared.device.lock() = Some(device);
    }

    /// A page asks for an address, so the browser may connect to its server.
    pub fn want(&self, url: &str) {
        self.shared.wanted.add(url);
    }

    pub fn device(&self) -> Option<Arc<dyn Loopback>> {
        self.shared.device.lock().clone()
    }

    /// Opens the port, if it is not open already.
    pub fn port(&self) -> io::Result<u16> {
        let mut own = self.port.lock();
        if let Some(port) = *own {
            return Ok(port);
        }
        if self.word.is_empty() {
            return Err(io::Error::other("the system has no random numbers for a password"));
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let shared = self.shared.clone();
        spawn("web-way", move || {
            for stream in listener.incoming() {
                if shared.lines.lock().has_ended {
                    return;
                }
                let (Ok(stream), shared) = (stream, shared.clone()) else { continue };
                // Without a thread the connection ends, and the page sees an error.
                let _ = spawn("web-line", move || {
                    // An error here is one of a connection, which has ended with it.
                    let _ = shared.serve(&Arc::new(stream));
                });
            }
        })?;
        *own = Some(port);
        Ok(port)
    }

    /// Changes the way. When this returns, nothing goes the old way any more.
    pub fn change(&self, way: Way) -> Result<(), String> {
        let mut lines = self.shared.lines.lock();
        if lines.way == way {
            return Ok(());
        }
        lines.way = way;
        lines.age += 1;
        self.shared.failures.lock().clear();
        self.shared.end_old(&mut lines)
    }

    /// The same for connections that a change has left. It says whether there are none now.
    pub fn finish_change(&self) -> Result<(), String> {
        self.shared.end_old(&mut self.shared.lines.lock())
    }

    /// Opens a connection for the embedder on the same way. It lasts as long as `work`.
    pub fn with<R>(&self, host: &str, port: u16, work: impl FnOnce(&TcpStream) -> R) -> Option<R> {
        let (way, ticket) = self.shared.enter();
        let server = way.open(host.trim_matches(['[', ']']), port, &ticket).ok()?;
        Some(work(&server))
    }

    /// Why a server could not be reached, if `text` is what the browser says when the relay has no connection.
    pub fn reason(&self, url: &str, text: &str) -> Option<Words> {
        const VAGUE: [&str; 5] = [
            "ERR_TUNNEL_CONNECTION_FAILED",
            "ERR_EMPTY_RESPONSE",
            "ERR_CONNECTION_CLOSED",
            "ERR_CONNECTION_RESET",
            "ERR_PROXY_CONNECTION_FAILED",
        ];
        if !VAGUE.iter().any(|vague| text.ends_with(vague)) {
            return None;
        }
        let (host, port) = host_and_port(url)?;
        let failures = self.shared.failures.lock();
        failures.get(&key(host, port)).filter(|(_, at)| at.elapsed() < REASONS).map(|(words, _)| *words)
    }

    /// Ends all connections and the port.
    pub fn end(&self) {
        {
            let mut lines = self.shared.lines.lock();
            lines.has_ended = true;
            lines.open.values().for_each(|(_, line)| line.cut());
        }
        let port = *self.port.lock();
        if let Some(port) = port {
            // It looks at the end when somebody comes.
            let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.end();
    }
}

fn key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.trim_matches(['[', ']']).to_ascii_lowercase())
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name(name.into()).stack_size(256 << 10).spawn(work)
}

impl Shared {
    fn enter(&self) -> (Way, Ticket<'_>) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut lines = self.lines.lock();
        let age = lines.age;
        lines.open.insert(number, (age, Line::Asking));
        (lines.way.clone(), Ticket { shared: self, number, age })
    }

    /// Cuts what is older than the way, and waits until it is gone.
    fn end_old(&self, lines: &mut parking_lot::MutexGuard<'_, Lines>) -> Result<(), String> {
        /// A thread that begins to wait at the same moment as its connection is cut hears nothing of that, so it is cut again.
        const AGAIN: Duration = Duration::from_millis(20);
        let end = Instant::now() + CHANGE;
        loop {
            let age = lines.age;
            // One that looks up a name does nothing with the answer.
            let old = lines.open.values().filter(|(own, line)| *own < age && !matches!(line, Line::Asking));
            let count = old.inspect(|(_, line)| line.cut()).count();
            if count == 0 {
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(format!("{count} connections of the old network do not end"));
            }
            self.gone.wait_for(lines, AGAIN);
        }
    }

    fn note(&self, host: &str, port: u16, words: Words) {
        let mut failures = self.failures.lock();
        failures.retain(|_, (_, at)| at.elapsed() < REASONS);
        failures.insert(key(host, port), (words, Instant::now()));
    }

    /// Serves one connection of the browser.
    fn serve(&self, browser: &Arc<TcpStream>) -> io::Result<()> {
        // It only makes small messages faster.
        let _ = browser.set_nodelay(true);
        browser.set_read_timeout(Some(PATIENCE))?;
        let Some((head, rest)) = read_head(&**browser, Vec::new())? else { return Ok(()) };
        let Some(head) = Head::read(&head) else { return refuse(browser, "400 Bad Request", "") };
        if head.header("proxy-authorization") != Some(self.login.as_bytes()) {
            let ask = format!("Proxy-Authenticate: Basic realm=\"{NAME}\"\r\n");
            return refuse(browser, "407 Proxy Authentication Required", &ask);
        }
        browser.set_read_timeout(None)?;
        if head.host.trim_matches(['[', ']']) == DOOR_HOST {
            return refuse(browser, "204 No Content", "");
        }
        // A connection can be open for hours, so the lock must not be held for it.
        let device = self.device.lock().clone().filter(|_| is_loopback(&head.host));
        if let Some(device) = device {
            let Some(server) = device.connect(head.port) else {
                return self.fail(browser, &head, REFUSED);
            };
            return self.carry(browser, server, &head, &rest, None);
        }
        let host = head.host.trim_matches(['[', ']']);
        if !self.wanted.allows(host) {
            // Nobody waits for the answer but the browser itself.
            return refuse(browser, "502 Bad Gateway", "");
        }
        let (way, ticket) = self.enter();
        // A proxy for the web takes such a request as it is, and some of them make no tunnels to this port.
        let proxy = way.web_proxy().filter(|_| !head.is_tunnel);
        let opened = match proxy {
            Some(proxy) => proxy.open(&ticket),
            None => way.open(host, head.port, &ticket),
        };
        let server = match opened {
            Ok(server) => server,
            Err(words) => {
                // A change must not wait for the browser, which still reads the answer.
                drop(ticket);
                return self.fail(browser, &head, words);
            }
        };
        server.set_read_timeout(None)?;
        if !ticket.put(Line::Open { browser: browser.clone(), server: server.clone() }) {
            return Ok(());
        }
        let login = proxy.map(|proxy| proxy.authorization().unwrap_or_default());
        self.carry(browser, server, &head, &rest, login)
    }

    fn fail(&self, browser: &TcpStream, head: &Head<'_>, words: Words) -> io::Result<()> {
        self.note(&head.host, head.port, words);
        if head.is_tunnel {
            return refuse(browser, "502 Bad Gateway", "");
        }
        // An answer would be taken for the page.
        browser.shutdown(Shutdown::Both)
    }

    /// Carries a request and all that follows, until one side ends. `proxy` is the header for a proxy that takes the request
    /// as it is.
    fn carry(
        &self,
        browser: &Arc<TcpStream>,
        server: Arc<dyn Stream>,
        head: &Head<'_>,
        rest: &[u8],
        proxy: Option<String>,
    ) -> io::Result<()> {
        if head.is_tunnel {
            write_all(&**browser, b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        } else {
            write_all(&*server, &head.for_server(proxy.as_deref()))?;
        }
        write_all(&*server, rest)?;
        let (from, to, state) = (browser.clone(), server.clone(), Arc::new(Answer::default()));
        let answer = state.clone();
        let up = spawn("web-line-up", move || {
            copy(&*from, &*to);
            let end = Instant::now() + REST;
            // The other thread may begin to wait for the server at this moment.
            while !answer.is_over.load(Ordering::Acquire) {
                if !answer.is_redirect.load(Ordering::Acquire) || Instant::now() >= end {
                    to.end();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        })?;
        let answered =
            if head.is_tunnel { Ok(true) } else { answer_once(&*server, browser, proxy.is_some(), &state) };
        match answered {
            Ok(true) => {
                copy(&*server, &**browser);
                if state.is_redirect.load(Ordering::Acquire) {
                    read_rest(&*server);
                }
            }
            Ok(false) => self.note(&head.host, head.port, "net::ERR_PROXY_CONNECTION_FAILED"),
            // The connection has ended in the middle of an answer.
            Err(_) => {}
        }
        state.is_over.store(true, Ordering::Release);
        server.end();
        // What was written still arrives.
        let _ = browser.shutdown(Shutdown::Write);
        // The browser closes its side after that.
        let _ = up.join();
        Ok(())
    }
}

/// What the two threads of a connection know about the answer of the server.
#[derive(Default)]
struct Answer {
    /// It sends the browser to another address.
    is_redirect: AtomicBool,
    is_over: AtomicBool,
}

/// The first lines of a request to a proxy.
struct Head<'a> {
    is_tunnel: bool,
    method: &'a [u8],
    /// With brackets for an address of the new kind.
    host: String,
    port: u16,
    /// As it was in the request.
    target: &'a str,
    lines: Vec<(&'a [u8], &'a [u8])>,
}

impl<'a> Head<'a> {
    fn read(text: &'a [u8]) -> Option<Head<'a>> {
        let mut lines = text.split(|c| *c == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
        let mut first = lines.next()?.split(|c| *c == b' ');
        let (method, target) = (first.next()?, std::str::from_utf8(first.next()?).ok()?);
        let is_tunnel = method == b"CONNECT";
        let (host, port) = if is_tunnel {
            let (host, port) = target.rsplit_once(':')?;
            (host, port.parse().ok()?)
        } else {
            host_and_port(target)?
        };
        let lines = lines.filter_map(|line| {
            let at = line.iter().position(|c| *c == b':')?;
            Some((&line[..at], line[at + 1..].trim_ascii()))
        });
        let host = host.to_owned();
        Some(Head { is_tunnel, method, host, port, target, lines: lines.collect() })
    }

    fn header(&self, name: &str) -> Option<&'a [u8]> {
        self.lines.iter().find(|(own, _)| own.eq_ignore_ascii_case(name.as_bytes())).map(|(_, value)| *value)
    }

    /// The request as a server gets it, or with `proxy` another proxy. It is the only one of its connection.
    fn for_server(&self, proxy: Option<&str>) -> Vec<u8> {
        let path = {
            let rest = self.target.split_once("://").map_or(self.target, |(_, rest)| rest);
            rest.find(['/', '?']).map_or("", |at| &rest[at..])
        };
        let mut out = self.method.to_vec();
        out.push(b' ');
        match proxy {
            Some(_) => out.extend(self.target.as_bytes()),
            None if path.starts_with('/') => out.extend(path.as_bytes()),
            None => out.extend(format!("/{path}").as_bytes()),
        }
        out.extend(b" HTTP/1.1\r\n");
        for (name, value) in &self.lines {
            if !is_for_neighbour(name) {
                out.extend([*name, b": ", *value, b"\r\n"].concat());
            }
        }
        out.extend(proxy.unwrap_or_default().as_bytes());
        out.extend(b"Connection: close\r\n\r\n");
        out
    }
}

/// Whether a header is about one connection and not about the page.
fn is_for_neighbour(name: &[u8]) -> bool {
    [&b"proxy-authorization"[..], b"proxy-connection", b"connection", b"keep-alive"]
        .iter()
        .any(|own| name.eq_ignore_ascii_case(own))
}

/// Reads until the empty line, after what is there already. Gives the head and what came after it, or None if nothing came.
fn read_head(from: &dyn Stream, mut all: Vec<u8>) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let (mut block, mut start) = ([0; 4096], 0);
    loop {
        if let Some(at) = all[start..].windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = all.split_off(start + at + 4);
            return Ok(Some((all, rest)));
        }
        if all.len() > LONGEST_HEAD {
            return Err(ErrorKind::InvalidData.into());
        }
        // The empty line can begin in this block.
        start = all.len().saturating_sub(3);
        match from.read(&mut block)? {
            0 if all.is_empty() => return Ok(None),
            0 => return Err(ErrorKind::UnexpectedEof.into()),
            count => all.extend_from_slice(&block[..count]),
        }
    }
}

/// Gives the head of an answer to the browser, which must not use this connection for another request. False if the proxy
/// behind the relay wants to know who asks: the browser would tell it the password of the relay.
fn answer_once(
    server: &dyn Stream,
    browser: &TcpStream,
    is_proxy: bool,
    answer: &Answer,
) -> io::Result<bool> {
    let mut before = Vec::new();
    loop {
        let Some((head, rest)) = read_head(server, before)? else { return Ok(true) };
        let status = head.split(|c| *c == b' ').nth(1).unwrap_or_default();
        if is_proxy && status == b"407" {
            return Ok(false);
        }
        let mut out = Vec::with_capacity(head.len() + rest.len() + 32);
        for line in head[..head.len() - 2].split_inclusive(|c| *c == b'\n') {
            let name = line.split(|c| *c == b':').next().unwrap_or_default();
            if !is_for_neighbour(name) {
                out.extend(line);
            }
        }
        // Another answer follows one of these.
        let is_last = !status.starts_with(b"1");
        if is_last {
            out.extend(b"Connection: close\r\n");
        }
        out.extend(b"\r\n");
        // The browser can end the connection as soon as it has the head.
        answer.is_redirect.store(is_redirect(status), Ordering::Release);
        write_all(browser, &out)?;
        if is_last {
            // The browser may have gone already. The rest of a redirect is read all the same.
            let _ = write_all(browser, &rest);
            return Ok(true);
        }
        before = rest;
    }
}

/// Whether the browser goes to another address after this answer. A 304 has no more to say.
fn is_redirect(status: &[u8]) -> bool {
    [&b"301"[..], b"302", b"303", b"307", b"308"].contains(&status)
}

/// Answers without a server, and ends the connection when the browser has read that.
fn refuse(browser: &TcpStream, status: &str, header: &str) -> io::Result<()> {
    /// What a request can have after its head. A connection that closes before all is read takes its answer with it.
    const MOST: usize = 64 << 20;
    let length = if status.starts_with("204") { "" } else { "Content-Length: 0\r\n" };
    let text = format!("HTTP/1.1 {status}\r\n{header}{length}Connection: close\r\n\r\n");
    write_all(browser, text.as_bytes())?;
    browser.shutdown(Shutdown::Write)?;
    browser.set_read_timeout(Some(Duration::from_secs(5)))?;
    let (mut block, mut seen) = ([0; BLOCK], 0);
    while seen < MOST {
        match Stream::read(browser, &mut block)? {
            0 => break,
            count => seen += count,
        }
    }
    Ok(())
}

/// Copies until one of the two ends.
fn copy(from: &dyn Stream, to: &dyn Stream) {
    let mut block = vec![0; BLOCK];
    while let Ok(count @ 1..) = from.read(&mut block) {
        if write_all(to, &block[..count]).is_err() {
            return;
        }
    }
}

/// Reads what the server still says, for nobody.
fn read_rest(server: &dyn Stream) {
    let (mut block, mut seen) = ([0; 4096], 0);
    while let Ok(count @ 1..) = server.read(&mut block) {
        seen += count;
        if seen >= LONGEST_REST {
            return;
        }
    }
}

fn write_all(to: &dyn Stream, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        let count = to.write(data)?;
        data = data.get(count..).filter(|_| count > 0).ok_or(ErrorKind::WriteZero)?;
    }
    Ok(())
}

impl Stream for TcpStream {
    fn read(&self, into: &mut [u8]) -> io::Result<usize> {
        let mut own = self;
        loop {
            match Read::read(&mut own, into) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                other => return other,
            }
        }
    }

    fn write(&self, data: &[u8]) -> io::Result<usize> {
        let mut own = self;
        loop {
            match Write::write(&mut own, data) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                other => return other,
            }
        }
    }

    fn end(&self) {
        // The other side may have ended it already.
        let _ = self.shutdown(Shutdown::Both);
        wake(self);
    }
}

/// Ends the calls of other threads that wait for a connection. On Windows, they do not hear that this side has shut it down.
#[cfg(windows)]
fn wake(stream: &TcpStream) {
    use std::os::windows::io::AsRawSocket;

    // SAFETY: the socket is open as long as the stream. Without a structure, the call means everything that waits for it.
    unsafe {
        windows_sys::Win32::System::IO::CancelIoEx(stream.as_raw_socket() as _, std::ptr::null());
    }
}

#[cfg(not(windows))]
fn wake(_: &TcpStream) {}

#[cfg(test)]
mod tests;
