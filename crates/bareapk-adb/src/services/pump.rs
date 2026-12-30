//! Connections with sockets of the device: `adb forward`, and the other end of `adb reverse`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use bareapk_os::abi::{AF_INET, AF_INET6, AF_UNIX, SHUT_RDWR, SOCK_CLOEXEC, SOCK_STREAM};
use bareapk_os::{Errno, Fd, Os, SockAddr};

use crate::stream::{Reader, Stream, Writer};

const BLOCK: usize = 64 << 10;

/// Connects to what a service name says: `tcp:PORT`, `tcp:PORT:HOST`, `localabstract:NAME` and other Unix sockets.
pub(crate) fn connect(os: &Os, service: &str) -> Result<Fd, Errno> {
    let (kind, name) = service.split_once(':').ok_or(Errno::EINVAL)?;
    if kind != "tcp" {
        return open(os, AF_UNIX, &unix(kind, name)?);
    }
    let (port, host) = name.split_once(':').map_or((name, None), |(port, host)| (port, Some(host)));
    let port: u16 = port.parse().map_err(|_| Errno::EINVAL)?;
    let hosts = match host {
        None => vec![IpAddr::from(Ipv4Addr::LOCALHOST), Ipv6Addr::LOCALHOST.into()],
        Some(host) => os.resolve(host, 0).map_err(|_| Errno::EHOSTUNREACH)?,
    };
    let mut result = Err(Errno::EHOSTUNREACH);
    for host in hosts {
        let family = if host.is_ipv4() { AF_INET } else { AF_INET6 };
        result = open(os, family, &SocketAddr::new(host, port).into());
        if result.is_ok() {
            break;
        }
    }
    result
}

/// The address of a Unix socket by the kinds of names that `adb` has.
pub(crate) fn unix(kind: &str, name: &str) -> Result<SockAddr, Errno> {
    match kind {
        "localabstract" => Ok(SockAddr::unix_abstract(name)),
        "localreserved" => Ok(SockAddr::unix_path(format!("/dev/socket/{name}"))),
        "local" | "localfilesystem" => Ok(SockAddr::unix_path(name)),
        _ => Err(Errno::EINVAL),
    }
}

fn open(os: &Os, family: i32, address: &SockAddr) -> Result<Fd, Errno> {
    let socket = os.socket(family, SOCK_STREAM | SOCK_CLOEXEC, 0)?;
    match os.connect(socket, address) {
        Ok(()) => Ok(socket),
        Err(error) => {
            let _ = os.close(socket);
            Err(error)
        }
    }
}

/// Carries data both ways until one side ends. Closes the socket.
pub(crate) fn run(os: &Arc<Os>, socket: Fd, stream: &Arc<Stream>) -> bool {
    let (kernel, incoming) = (os.clone(), stream.clone());
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let started = crate::link::spawn("adb stream", move || {
        let mut reader = Reader(incoming);
        let mut block = vec![0; BLOCK];
        while let Ok(count @ 1..) = reader.read(&mut block) {
            if write_all(&kernel, socket, &block[..count]).is_err() {
                break;
            }
        }
        // Wakes the other direction. A client that has gone reads nothing more.
        let _ = kernel.shutdown(socket, SHUT_RDWR);
        drop(tell);
    });
    if started.is_ok() {
        let mut writer = Writer(stream.clone());
        let mut block = vec![0; BLOCK];
        while let Ok(count @ 1..) = os.read(socket, &mut block) {
            if writer.write_all(&block[..count]).is_err() {
                break;
            }
        }
        stream.close();
        let _ = told.recv();
    }
    let _ = os.close(socket);
    true
}

fn write_all(os: &Os, socket: Fd, mut data: &[u8]) -> Result<(), Errno> {
    while !data.is_empty() {
        let count = os.write(socket, data)?;
        data = data.get(count..).ok_or(Errno::EIO)?;
    }
    Ok(())
}
