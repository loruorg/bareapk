//! `android/multinetwork.h`: networks by their numbers, and questions for names. There is one network, so each choice is right.

use bareapk_native::{Thread, user};
use bareapk_os::abi::{AF_UNIX, SOCK_CLOEXEC, SOCK_STREAM};
use bareapk_os::{Errno, Fd, Os, SockAddr};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::{Answer, Guest, Library, text};

/// `EAI_FAIL`
const NO_ANSWER: u64 = 4;
/// `ResNsendFlags` are for the cache and the tries of the system.
const WISHES: u32 = 0;

/// The functions give errors as numbers of Linux below zero.
fn answer(result: Result<i32, Errno>) -> Answer {
    Ok(result.map_or_else(|e| e.as_syscall() as u64, |v| v as u32 as u64))
}

/// A question in the form of DNS.
fn question(name: &str, class: u16, kind: u16) -> Option<Vec<u8>> {
    // One question, and the server may ask others.
    let mut out = vec![0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.trim_end_matches('.').split('.') {
        out.push(u8::try_from(label.len()).ok().filter(|len| (1..64).contains(len))?);
        out.extend(label.as_bytes());
    }
    out.push(0);
    out.extend(kind.to_be_bytes());
    out.extend(class.to_be_bytes());
    Some(out)
}

/// Gives a question to the service for names. The descriptor is ready as soon as the answer is there.
fn ask(os: &Os, message: &[u8]) -> Result<Fd, Errno> {
    let fd = os.socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0)?;
    let request = format!("resnsend 0 {WISHES} {}\0", BASE64_STANDARD.encode(message));
    let sent = os
        .connect(fd, &SockAddr::unix_path("/dev/socket/dnsproxyd"))
        .and_then(|()| os.write(fd, request.as_bytes()));
    sent.map(|_| fd).inspect_err(|_| {
        // Nobody knows the descriptor yet.
        let _ = os.close(fd);
    })
}

fn query(_: &Guest, t: &mut Thread) -> Answer {
    let mut from = t.arguments();
    let _network = from.long();
    let [name, class, kind] = [from.integer(), from.integer(), from.integer()].map(|v| v.unwrap_or(0));
    let message = text(name).and_then(|name| question(&name, class as u16, kind as u16));
    answer(message.ok_or(Errno::EINVAL).and_then(|message| ask(t.os(), &message)))
}

fn send(_: &Guest, t: &mut Thread) -> Answer {
    /// No message is longer.
    const MOST: u64 = 1 << 16;
    let mut from = t.arguments();
    let _network = from.long();
    let [at, len] = [from.integer(), from.integer()].map(|v| v.unwrap_or(0));
    let message = if len < MOST { user::read_bytes(at, len as usize) } else { Err(Errno::EMSGSIZE) };
    answer(message.and_then(|message| ask(t.os(), &message)))
}

fn read_exactly(os: &Os, fd: Fd, mut to: &mut [u8]) -> Result<(), Errno> {
    while !to.is_empty() {
        match os.read(fd, to)? {
            0 => return Err(Errno::ECONNREFUSED),
            n => to = &mut to[n..],
        }
    }
    Ok(())
}

fn number(os: &Os, fd: Fd) -> Result<i32, Errno> {
    let mut bytes = [0; 4];
    read_exactly(os, fd, &mut bytes)?;
    Ok(i32::from_be_bytes(bytes))
}

/// Writes the answer, and gives its length.
fn take_answer(t: &Thread, fd: Fd) -> Result<i32, Errno> {
    let (os, [result, to, room]) = (t.os(), [1, 2, 3].map(|i| t.argument(i)));
    let code = number(os, fd)?;
    if code < 0 {
        return Err(Errno::from_raw(-code));
    }
    let len = number(os, fd)?;
    if len as u64 > room {
        return Err(Errno::EMSGSIZE);
    }
    let mut message = vec![0; len as usize];
    read_exactly(os, fd, &mut message)?;
    user::write(result, code)?;
    user::write_bytes(to, &message)?;
    Ok(len)
}

fn result(_: &Guest, t: &mut Thread) -> Answer {
    let fd = t.argument(0) as i32;
    let taken = take_answer(t, fd);
    // The descriptor belongs to this function, whatever comes.
    let _ = t.os().close(fd);
    answer(taken)
}

/// `getaddrinfo` of the C library knows the only network.
fn addresses(_: &Guest, t: &mut Thread) -> Answer {
    let mut from = t.arguments();
    let _network = from.long();
    let wishes = [from.integer(), from.integer(), from.integer(), from.integer()].map(|v| v.unwrap_or(0));
    match t.system_symbol("libc.so", "getaddrinfo") {
        Ok(f) => t.call(f, &wishes),
        Err(_) => Ok(NO_ANSWER),
    }
}

/// `NETWORK_UNSPECIFIED`: the app has chosen none.
fn none(_: &Guest, t: &mut Thread) -> Answer {
    answer(user::write(t.argument(0), 0u64).map(|()| 0))
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("android_setsocknetwork", |_, _| Ok(0)),
        ("android_setprocnetwork", |_, _| Ok(0)),
        ("android_getprocnetwork", none),
        ("android_setprocdns", |_, _| Ok(0)),
        ("android_getprocdns", none),
        ("android_getaddrinfofornetwork", addresses),
        ("android_res_nquery", query),
        ("android_res_nsend", send),
        ("android_res_nresult", result),
        ("android_res_cancel", |_, t| {
            let _ = t.os().close(t.argument(0) as i32);
            Ok(0)
        }),
        // What counts the traffic of an app by its parts.
        ("android_tag_socket", |_, _| Ok(0)),
        ("android_tag_socket_with_uid", |_, _| Ok(0)),
        ("android_untag_socket", |_, _| Ok(0)),
    ])
}
