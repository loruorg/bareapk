//! What a client can ask for when it opens a stream.

mod frame;
mod pump;
pub(crate) mod reverse;
mod shell;
mod sync;

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bareapk_os::act_as;

use crate::link::Link;
use crate::stream::{Reader, Stream, Writer};
use crate::turns::Turn;
use crate::wire::Command;

/// If a service is a connection with a socket of the device.
pub(crate) fn connects(service: &str) -> bool {
    service.split_once(':').is_some_and(|(kind, _)| kind == "tcp" || kind.starts_with("local"))
}

/// Runs the service with this name. `ids` are the numbers of the stream here and at the client. One that [`connects`] does that
/// when it has its turn.
pub(crate) fn run(
    link: &Arc<Link>,
    service: &str,
    ids: (u32, u32),
    stream: &Arc<Stream>,
    turn: Option<Turn>,
) {
    let accept = || link.send(Command::Okay, ids.0, ids.1, &[]).is_ok();
    let os = link.shared.device.os();
    let (name, rest) = service.split_once(':').unwrap_or((service, ""));
    let base = name.split(',').next().unwrap_or(name);
    let known = match base {
        "shell" => accept() && shell::run(link, name, rest, stream),
        "exec" => accept() && shell::run(link, "exec,raw", rest, stream),
        "sync" => accept() && sync::run(link, stream),
        "framebuffer" => accept() && frame::run(link, stream),
        "reverse" => accept() && reverse::run(link, rest, stream),
        "root" | "unroot" => accept() && change_user(link, base == "root", stream),
        "jdwp" if !rest.is_empty() => match rest.parse() {
            Ok(pid) if link.shared.device.processes_with_java().contains(&pid) => {
                accept() && debug(link, pid, stream)
            }
            _ => false,
        },
        "jdwp" | "track-jdwp" => accept() && list_processes(link, base, stream),
        _ => {
            turn.iter().for_each(Turn::wait);
            // The daemon of a phone has rights of its own, and not those of the app.
            let socket = act_as(link.shared.user().actor(), || pump::connect(&os, service));
            drop(turn);
            socket.is_ok_and(|socket| accept() && pump::run(&os, socket, stream))
        }
    };
    if known {
        stream.close();
    } else {
        link.forget(ids.0);
        stream.on_close();
        let _ = link.send(Command::Close, 0, ids.1, &[]);
    }
}

fn change_user(link: &Link, to_root: bool, stream: &Arc<Stream>) -> bool {
    let was_root = link.shared.is_root.swap(to_root, Ordering::Relaxed);
    let text = match (was_root, to_root) {
        (true, true) => "adbd is already running as root\n",
        (false, false) => "adbd not running as root\n",
        (false, true) => "restarting adbd as root\n",
        (true, false) => "restarting adbd as non root\n",
    };
    let sent = Writer(stream.clone()).write_all(text.as_bytes());
    if was_root != to_root {
        // The client waits until the device goes away and comes back.
        stream.close();
        if sent.is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
        link.hang_up();
    }
    true
}

fn debug(link: &Link, pid: i32, stream: &Arc<Stream>) -> bool {
    let (from, to) = (Box::new(Reader(stream.clone())), Box::new(Writer(stream.clone())));
    // The client sees the end of the stream, and has no place for a reason.
    let _ = link.shared.device.debug(pid, from, to);
    true
}

/// Sends the numbers of the processes that a debugger can ask. An app that starts again has another number, and a client that
/// wants to know that gets the new list until it goes.
fn list_processes(link: &Link, name: &str, stream: &Arc<Stream>) -> bool {
    const LOOK: Duration = Duration::from_secs(2);
    let is_tracked = name == "track-jdwp";
    let mut last = None;
    loop {
        let list: String =
            link.shared.device.processes_with_java().iter().map(|pid| format!("{pid}\n")).collect();
        if last.as_ref() != Some(&list) {
            // With a length in front, the list can come again.
            let text = if is_tracked { format!("{:04x}{list}", list.len()) } else { list.clone() };
            if stream.send(text.as_bytes()).is_err() || !is_tracked {
                return true;
            }
            last = Some(list);
        }
        if stream.ends_within(LOOK) {
            return true;
        }
    }
}

/// Fills the buffer, or says that the stream ended.
fn exactly<const N: usize>(from: &mut impl Read) -> std::io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}
