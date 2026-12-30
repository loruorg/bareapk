//! What a client can ask for when it opens a stream.

mod frame;
mod pump;
pub(crate) mod reverse;
mod shell;
mod sync;

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::link::Link;
use crate::stream::{Reader, Stream, Writer};
use crate::wire::Command;

/// Runs the service with this name. `ids` are the numbers of the stream here and at the client.
pub(crate) fn run(link: &Arc<Link>, service: &str, ids: (u32, u32), stream: &Arc<Stream>) {
    let accept = || link.send(Command::Okay, ids.0, ids.1, &[]).is_ok();
    let (name, rest) = service.split_once(':').unwrap_or((service, ""));
    let base = name.split(',').next().unwrap_or(name);
    let known = match base {
        "shell" => accept() && shell::run(link, name, rest, stream),
        "exec" => accept() && shell::run(link, "exec,raw", rest, stream),
        "sync" => accept() && sync::run(link, stream),
        "framebuffer" => accept() && frame::run(link, stream),
        "reverse" => accept() && reverse::run(link, rest, stream),
        "root" | "unroot" => accept() && change_user(link, base == "root", stream),
        // No process of this device can be debugged yet, and the list stays open.
        "jdwp" | "track-jdwp" => accept() && wait_for_end(base, stream),
        _ => match pump::connect(link.shared.device.os(), service) {
            Ok(socket) => accept() && pump::run(link.shared.device.os(), socket, stream),
            Err(_) => false,
        },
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
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        link.hang_up();
    }
    true
}

fn wait_for_end(name: &str, stream: &Arc<Stream>) -> bool {
    if name == "track-jdwp" && stream.send(b"0000").is_err() {
        return true;
    }
    let _ = std::io::copy(&mut Reader(stream.clone()), &mut std::io::sink());
    true
}

/// Fills the buffer, or says that the stream ended.
fn exactly<const N: usize>(from: &mut impl Read) -> std::io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}
