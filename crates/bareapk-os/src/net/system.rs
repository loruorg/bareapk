//! Sockets of the system in `/dev/socket` that the C library of a phone talks to: name lookups and the log.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::RwLock;

use super::local::{Endpoint, Flavor, UnixSocket};
use super::{Outgoing, SockAddr, Wait};
use crate::Os;
use crate::abi::*;
use crate::errno::Errno;

/// What stands behind a socket of the system.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum System {
    Names,
    Log,
}

/// A line that guest code has written to the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogLine<'a> {
    /// `0` for the main log, `3` for the system, `4` for crashes.
    pub buffer: u8,
    pub tid: u16,
    /// From 2 for "verbose" to 7 for "fatal".
    pub priority: u8,
    pub tag: &'a [u8],
    pub text: &'a [u8],
}

/// Tag of the lines that name what an app used and nobody has written.
const MISSING_TAG: &str = "BareAPK";

pub type LogSink = Box<dyn Fn(&LogLine<'_>) + Send + Sync>;

pub(crate) struct Sockets {
    names: Arc<Endpoint>,
    log: Arc<Endpoint>,
    sink: RwLock<Option<LogSink>>,
}

impl Default for Sockets {
    fn default() -> Sockets {
        let names = Endpoint::system(Flavor::Stream, System::Names);
        let _ = names.listen(64);
        Sockets { names, log: Endpoint::system(Flavor::Datagram, System::Log), sink: RwLock::default() }
    }
}

impl Sockets {
    pub fn find(&self, path: &[u8]) -> Option<Arc<Endpoint>> {
        match path {
            b"/dev/socket/dnsproxyd" => Some(self.names.clone()),
            b"/dev/socket/logdw" => Some(self.log.clone()),
            _ => None,
        }
    }

    /// Takes a message for the log: buffer, thread and time in 11 bytes, then the priority and two texts.
    pub fn log(&self, message: &[u8]) {
        let Some((head, rest)) = message.split_at_checked(11) else { return };
        // The event log has numbers instead of texts.
        if matches!(head[0], 2 | 5 | 6) {
            return;
        }
        let Some((priority, texts)) = rest.split_first() else { return };
        let Some(end) = texts.iter().position(|b| *b == 0) else { return };
        let text = &texts[end + 1..];
        let line = LogLine {
            buffer: head[0],
            tid: u16::from_le_bytes([head[1], head[2]]),
            priority: *priority,
            tag: &texts[..end],
            text: text.strip_suffix(&[0]).unwrap_or(text),
        };
        if let Some(sink) = &*self.sink.read() {
            sink(&line);
        }
    }
}

/// The answer of the lookup service begins with a number of three digits.
const FOUND: &[u8] = b"222\0";
const FAILED: &[u8] = b"401\0";
const UNKNOWN: &[u8] = b"500\0";

/// Numbers of the names that programs use for ports.
fn port(service: &str) -> Option<u16> {
    match service {
        "^" => Some(0),
        "http" => Some(80),
        "https" => Some(443),
        "ftp" => Some(21),
        "ssh" => Some(22),
        "domain" => Some(53),
        "ntp" => Some(123),
        "imap" => Some(143),
        "imaps" => Some(993),
        "smtp" => Some(25),
        "submission" => Some(587),
        number => number.parse().ok(),
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn number(&mut self, v: i32) {
        self.0.extend(v.to_be_bytes());
    }

    fn bytes(&mut self, b: &[u8]) {
        self.number(b.len() as i32);
        self.0.extend_from_slice(b);
    }
}

fn failed(code: i32) -> Vec<u8> {
    let mut w = Writer(FAILED.to_vec());
    w.number(code);
    w.0
}

impl Os {
    /// Sets who hears what guest code writes to Android's log.
    pub fn set_log_sink(&self, f: LogSink) {
        *self.net.system.sink.write() = Some(f);
    }

    /// Writes a line to the log that guest code also writes to. Priorities go from 2 for "verbose" to 7 for "fatal".
    pub fn log_line(&self, priority: u8, tag: &str, text: &str) {
        let line = LogLine {
            buffer: 0,
            tid: self.gettid() as u16,
            priority,
            tag: tag.as_bytes(),
            text: text.as_bytes(),
        };
        if let Some(sink) = &*self.net.system.sink.read() {
            sink(&line);
        }
    }

    /// Notes one use of something that nobody has written. The log gets the name when it is new.
    pub fn count_missing(&self, counts: &mut BTreeMap<String, u64>, name: String) {
        if !counts.contains_key(&name) {
            self.log_line(5, MISSING_TAG, &format!("missing: {name}"));
        }
        *counts.entry(name).or_default() += 1;
    }

    /// Answers one client of the lookup service. The resolver of the host can take long, so each has a thread.
    pub(crate) fn serve_names(&self, server: Arc<Endpoint>) {
        let Some(os) = self.me.upgrade() else { return };
        let work = move || {
            // The socket closes the connection at the end.
            let end = server.clone();
            let _socket = UnixSocket::new(server, SOCK_STREAM);
            let mut request = vec![];
            let mut part = [0; 1024];
            while !request.contains(&0) && request.len() < 8192 {
                match end.receive(&os, &mut part, 0, Wait::Until(None)) {
                    Ok(m) if m.len > 0 => request.extend_from_slice(&part[..m.len]),
                    _ => break,
                }
            }
            let line = request.split(|b| *b == 0).next().unwrap_or_default();
            let answer = os.answer(&String::from_utf8_lossy(line));
            let _ = end.send(&os, Outgoing { bytes: &answer, to: None, rights: vec![] }, Wait::Until(None));
            os.thread_exit();
        };
        // Without a thread the connection closes, and the lookup fails.
        let _ = std::thread::Builder::new().name("name lookup".into()).spawn(work);
    }

    fn answer(&self, request: &str) -> Vec<u8> {
        let words: Vec<&str> = request.split(' ').collect();
        let number = |i: usize| words.get(i).and_then(|w| w.parse::<i32>().ok()).unwrap_or(0);
        match words.first().copied() {
            Some("getaddrinfo") if words.len() >= 7 => {
                // `-1` stands for "no wishes".
                let wish = |i: usize| number(i).max(0);
                self.address_list(words[1], words[2], wish(3), wish(4), wish(5), wish(6))
            }
            Some("gethostbyname") if words.len() >= 4 => self.host_entry(words[2], number(3)),
            Some("gethostbyaddr") => failed(8),
            Some("resnsend") if words.len() >= 4 => self.message(words[3]),
            _ => UNKNOWN.to_vec(),
        }
    }

    /// The result of a question as a number, and the message behind it. An error is a number below zero.
    fn message(&self, question: &str) -> Vec<u8> {
        let asked = BASE64_STANDARD.decode(question).map_err(|_| Errno::EILSEQ);
        let mut w = Writer(vec![]);
        match asked.and_then(|message| self.answer_query(&message)) {
            Ok((result, answer)) => {
                w.number(i32::from(result));
                w.bytes(&answer);
            }
            Err(e) => w.number(-e.raw()),
        }
        w.0
    }

    fn address_list(
        &self,
        host: &str,
        service: &str,
        flags: i32,
        family: i32,
        kind: i32,
        protocol: i32,
    ) -> Vec<u8> {
        const PASSIVE: i32 = 1;
        const CANONICAL: i32 = 2;
        let Some(port) = port(service) else { return failed(8) };
        let found = if host == "^" {
            // Without a name it is this device, or every address of it for a server.
            let v6 = if flags & PASSIVE != 0 { "::" } else { "::1" };
            let v4 = if flags & PASSIVE != 0 { "0.0.0.0" } else { "127.0.0.1" };
            let all = [(AF_INET6, v6), (AF_INET, v4)];
            let wanted = all.iter().filter(|(f, _)| family == AF_UNSPEC || family == *f);
            Ok(wanted.filter_map(|(_, a)| a.parse::<IpAddr>().ok()).collect())
        } else {
            self.resolve(host, family)
        };
        let found = match found {
            Ok(all) => all,
            Err(e) => return failed(e as i32),
        };
        let kinds = [(SOCK_STREAM, 6), (SOCK_DGRAM, 17), (SOCK_RAW, 0)];
        let mut w = Writer(FOUND.to_vec());
        let mut first = true;
        for ip in found {
            for (k, p) in kinds {
                if kind != 0 && kind != k || protocol != 0 && p != 0 && protocol != p {
                    continue;
                }
                w.number(1);
                w.number(flags);
                w.number(if ip.is_ipv4() { AF_INET } else { AF_INET6 });
                w.number(k);
                w.number(if p == 0 { protocol } else { p });
                w.bytes(&SockAddr::Inet(SocketAddr::new(ip, port)).to_bytes());
                if first && flags & CANONICAL != 0 {
                    w.bytes(&[host.as_bytes(), &[0]].concat());
                } else {
                    w.number(0);
                }
                first = false;
            }
        }
        w.number(0);
        w.0
    }

    fn host_entry(&self, host: &str, family: i32) -> Vec<u8> {
        let family = if family == AF_INET6 { AF_INET6 } else { AF_INET };
        let found = match self.resolve(host, family) {
            Ok(all) => all,
            Err(e) => return failed(e as i32),
        };
        let mut w = Writer(FOUND.to_vec());
        w.bytes(&[host.as_bytes(), &[0]].concat());
        // No other names.
        w.number(0);
        w.number(family);
        w.number(if family == AF_INET { 4 } else { 16 });
        for ip in found {
            match ip {
                IpAddr::V4(a) => w.bytes(&a.octets()),
                IpAddr::V6(a) => w.bytes(&a.octets()),
            }
        }
        w.number(0);
        w.0
    }
}
