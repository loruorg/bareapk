//! `LocalSocket`: sockets with names inside of the session, which can carry open files.

use bareapk_os::abi::{MSG_CMSG_CLOEXEC, MSG_NOSIGNAL};
use bareapk_os::{Control, Errno, Fd, SockAddr};
use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::os::parcel::new_descriptor;

/// `LocalSocketAddress.Namespace`: in no folder, in that of the system, or a path.
const ABSTRACT: i32 = 0;
const RESERVED: i32 = 1;

fn number(env: &Env, descriptor: Ref) -> Result<Fd, Thrown> {
    if descriptor.is_null() {
        return Err(env.throw_null("the socket has no descriptor"));
    }
    env.field(descriptor, "descriptor")
}

fn failed(env: &Env, error: Errno) -> Thrown {
    env.throw_io(error.message())
}

fn address(name: &str, space: i32) -> SockAddr {
    match space {
        ABSTRACT => SockAddr::unix_abstract(name),
        RESERVED => SockAddr::unix_path(format!("/dev/socket/{name}")),
        _ => SockAddr::unix_path(name),
    }
}

fn connect(env: &Env, _this: Ref, socket: Ref, name: String, space: i32) -> Result<(), Thrown> {
    let fd = number(env, socket)?;
    env.blocking(|| env.vm().os().connect(fd, &address(&name, space))).map_err(|e| failed(env, e))
}

fn bind(env: &Env, _this: Ref, socket: Ref, name: String, space: i32) -> Result<(), Thrown> {
    let fd = number(env, socket)?;
    env.vm().os().bind(fd, &address(&name, space)).map_err(|e| failed(env, e))
}

/// Reads bytes. Open files that come with them go into a field of the socket.
fn receive(env: &Env, this: Ref, fd: Fd, buffer: &mut [u8]) -> Result<usize, Thrown> {
    let got = env.blocking(|| env.vm().os().recvmsg(fd, buffer, MSG_NOSIGNAL | MSG_CMSG_CLOEXEC));
    let got = got.map_err(|e| failed(env, e))?;
    for control in got.control {
        let Control::Rights(fds) = control else { continue };
        let list = env.ref_vec();
        for fd in fds {
            list.push(new_descriptor(env, fd)?);
        }
        let files = list.to_array(env.find_class("java/io/FileDescriptor")?)?;
        env.set_field(this, "inboundFileDescriptors", files)?;
    }
    Ok(got.len)
}

fn send(env: &Env, this: Ref, fd: Fd, mut bytes: &[u8]) -> Result<(), Thrown> {
    let files: Ref = env.field(this, "outboundFileDescriptors")?;
    let mut control = Vec::new();
    if !files.is_null() {
        let fds = env.elements::<Ref>(files)?.iter().map(|f| number(env, f)).collect::<Result<_, _>>()?;
        control.push(Control::Rights(fds));
        env.set_field(this, "outboundFileDescriptors", Ref::NULL)?;
    }
    while !bytes.is_empty() {
        let sent = env.blocking(|| env.vm().os().sendmsg(fd, bytes, MSG_NOSIGNAL, None, &control));
        bytes = &bytes[sent.map_err(|e| failed(env, e))?.min(bytes.len())..];
        // The files went with the first part.
        control.clear();
    }
    Ok(())
}

fn read_one(env: &Env, this: Ref, socket: Ref) -> Result<i32, Thrown> {
    let mut byte = [0];
    let count = receive(env, this, number(env, socket)?, &mut byte)?;
    Ok(if count == 0 { -1 } else { byte[0].into() })
}

fn read(env: &Env, this: Ref, array: Ref, start: i32, count: i32, socket: Ref) -> Result<i32, Thrown> {
    let out = env.array_range::<i8>(array, start, count)?;
    if count == 0 {
        return Ok(0);
    }
    let mut buffer = vec![0u8; count as usize];
    let length = receive(env, this, number(env, socket)?, &mut buffer)?;
    let bytes: Vec<i8> = buffer[..length].iter().map(|b| *b as i8).collect();
    out.write(0, &bytes);
    Ok(if length == 0 { -1 } else { length as i32 })
}

fn write_one(env: &Env, this: Ref, byte: i32, socket: Ref) -> Result<(), Thrown> {
    send(env, this, number(env, socket)?, &[byte as u8])
}

fn write(env: &Env, this: Ref, array: Ref, start: i32, count: i32, socket: Ref) -> Result<(), Thrown> {
    let from = env.array_range::<i8>(array, start, count)?;
    let mut buffer = vec![0i8; count as usize];
    from.read(0, &mut buffer);
    let bytes: Vec<u8> = buffer.into_iter().map(|b| b as u8).collect();
    send(env, this, number(env, socket)?, &bytes)
}

/// Whoever is on the other side is in the same process.
fn peer(env: &Env, _this: Ref, _socket: Ref) -> Result<Ref, Thrown> {
    let own = env.vm().os().identity();
    let numbers = (own.pid, own.uid as i32, own.gid as i32);
    env.new_object("android/net/Credentials", "(III)V", numbers)
}

pub(super) fn register(reg: &mut Registry) {
    const NAMED: &str = "(Ljava/io/FileDescriptor;Ljava/lang/String;I)V";
    reg.class("android/net/LocalSocketImpl")
        .method("connectLocal", NAMED, connect)
        .method("bindLocal", NAMED, bind)
        .method("read_native", "(Ljava/io/FileDescriptor;)I", read_one)
        .method("readba_native", "([BIILjava/io/FileDescriptor;)I", read)
        .method("write_native", "(ILjava/io/FileDescriptor;)V", write_one)
        .method("writeba_native", "([BIILjava/io/FileDescriptor;)V", write)
        .method("getPeerCredentials_native", "(Ljava/io/FileDescriptor;)Landroid/net/Credentials;", peer);
}
