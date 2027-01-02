//! `adb reverse`: ports of the device that lead to the computer of the client.

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bareapk_os::abi::{AF_INET, AF_UNIX, SHUT_RDWR, SO_REUSEADDR, SOCK_CLOEXEC, SOCK_STREAM, SOL_SOCKET};
use bareapk_os::{Errno, Fd, Os, SockAddr, act_as};
use parking_lot::Mutex;

use super::pump;
use crate::link::{Link, spawn};
use crate::stream::{Stream, Writer};

/// How long the client may take to connect to its own port.
const PATIENCE: Duration = Duration::from_secs(30);
/// Connections that may wait.
const BACKLOG: i32 = 16;

struct Rule {
    /// Where the device listens.
    from: String,
    /// What the client connects to.
    to: Arc<str>,
    socket: Fd,
}

/// The ports that a connection has opened on the device.
#[derive(Default)]
pub(crate) struct Table(Mutex<Vec<Rule>>);

impl Table {
    /// Closes all ports.
    pub fn clear(&self, os: &Os) {
        for rule in self.0.lock().drain(..) {
            // The thread that accepts wakes up and closes the socket.
            let _ = os.shutdown(rule.socket, SHUT_RDWR);
        }
    }

    fn remove(&self, os: &Os, from: &str) -> bool {
        let mut rules = self.0.lock();
        let Some(at) = rules.iter().position(|rule| rule.from == from) else { return false };
        let _ = os.shutdown(rules.swap_remove(at).socket, SHUT_RDWR);
        true
    }
}

/// Answers `reverse:...`.
pub(crate) fn run(link: &Arc<Link>, order: &str, stream: &Arc<Stream>) -> bool {
    let answer = match command(link, order) {
        Ok(answer) => answer,
        Err(text) => format!("FAIL{:04x}{text}", text.len()),
    };
    let _ = Writer(stream.clone()).write_all(answer.as_bytes());
    true
}

fn command(link: &Arc<Link>, order: &str) -> Result<String, String> {
    let os = link.shared.device.os();
    let counted = |text: &str| format!("{:04x}{text}", text.len());
    let (name, rest) = order.split_once(':').unwrap_or((order, ""));
    match name {
        "list-forward" => {
            let rules = link.reverse.0.lock();
            let lines: String = rules.iter().map(|r| format!("(reverse) {} {}\n", r.from, r.to)).collect();
            Ok(counted(&lines))
        }
        "killforward-all" => {
            link.reverse.clear(&os);
            Ok("OKAY".into())
        }
        "killforward" => {
            let done = link.reverse.remove(&os, rest);
            if done { Ok("OKAY".into()) } else { Err(format!("listener '{rest}' not found")) }
        }
        "forward" => {
            let (may_replace, rest) = match rest.strip_prefix("norebind:") {
                Some(rest) => (false, rest),
                None => (true, rest),
            };
            let (from, to) = rest.split_once(';').ok_or("the target of the forwarding is missing")?;
            if link.reverse.0.lock().iter().any(|rule| rule.from == from) {
                if !may_replace {
                    return Err(format!("cannot rebind existing socket {from}"));
                }
                link.reverse.remove(&os, from);
            }
            let (socket, port) = act_as(link.shared.user().actor(), || listen(&os, from))
                .map_err(|e| format!("cannot listen on {from}: {}", e.message()))?;
            let from = port.map_or_else(|| from.to_owned(), |port| format!("tcp:{port}"));
            let to: Arc<str> = to.into();
            link.reverse.0.lock().push(Rule { from, to: to.clone(), socket });
            let host = link.clone();
            spawn("adb reverse", move || accept(&host, socket, &to)).map_err(|e| e.to_string())?;
            Ok(format!("OKAY{}", port.map(|port| counted(&port.to_string())).unwrap_or_default()))
        }
        _ => Err("not a reverse forwarding command".into()),
    }
}

/// A socket that listens, and its port when the caller did not choose one.
fn listen(os: &Os, from: &str) -> Result<(Fd, Option<u16>), Errno> {
    let (kind, name) = from.split_once(':').ok_or(Errno::EINVAL)?;
    let (family, address) = if kind == "tcp" {
        let port: u16 = name.parse().map_err(|_| Errno::EINVAL)?;
        (AF_INET, SocketAddr::from((Ipv4Addr::LOCALHOST, port)).into())
    } else {
        (AF_UNIX, pump::unix(kind, name)?)
    };
    let socket = os.socket(family, SOCK_STREAM | SOCK_CLOEXEC, 0)?;
    let opened = (|| {
        if family == AF_INET {
            os.setsockopt(socket, SOL_SOCKET, SO_REUSEADDR, &1i32.to_le_bytes())?;
        }
        os.bind(socket, &address)?;
        os.listen(socket, BACKLOG)?;
        Ok(match os.getsockname(socket)? {
            SockAddr::Inet(bound) if name == "0" => Some(bound.port()),
            _ => None,
        })
    })();
    match opened {
        Ok(port) => Ok((socket, port)),
        Err(error) => {
            let _ = os.close(socket);
            Err(error)
        }
    }
}

fn accept(link: &Arc<Link>, socket: Fd, to: &str) {
    let os = link.shared.device.os();
    while let Ok((client, _)) = os.accept(socket, SOCK_CLOEXEC) {
        // Here, and not in the new thread, because tools know their connections by the order.
        let opened = link.open(to);
        let (link, stream) = (link.clone(), opened.as_ref().ok().cloned());
        let started = spawn("adb reverse", move || {
            let os = link.shared.device.os();
            match opened {
                Ok(stream) if stream.is_accepted(PATIENCE) => {
                    pump::run(&os, client, &stream);
                }
                Ok(stream) => {
                    stream.close();
                    let _ = os.close(client);
                }
                Err(_) => {
                    let _ = os.close(client);
                }
            }
        });
        if started.is_err() {
            stream.iter().for_each(|stream| stream.close());
            let _ = os.close(client);
        }
    }
    let _ = os.close(socket);
}
