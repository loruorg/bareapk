//! Servers of the app for its own pages. The browser runs on the computer, where the ports of the session do not exist. What it
//! wants from `localhost` comes here, and this side carries it into the session.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Weak};

use bareapk_os::abi::{AF_INET, AF_INET6, SHUT_RDWR, SOCK_CLOEXEC, SOCK_STREAM};
use bareapk_os::{Errno, Fd, Os};
use bareapk_web::browser::{Loopback, Stream};

pub(super) struct Ports(Weak<Os>);

impl Ports {
    pub fn new(os: &Arc<Os>) -> Arc<Self> {
        Arc::new(Self(Arc::downgrade(os)))
    }
}

impl Loopback for Ports {
    fn connect(&self, port: u16) -> Option<Arc<dyn Stream>> {
        let os = self.0.upgrade()?;
        let socket = connect(&os, port).ok()?;
        Some(Arc::new(Inside { os, socket }))
    }

    fn is_open(&self, port: u16) -> bool {
        self.0.upgrade().is_some_and(|os| os.has_server(port))
    }
}

/// A connection inside of the session.
struct Inside {
    os: Arc<Os>,
    socket: Fd,
}

impl Stream for Inside {
    fn read(&self, into: &mut [u8]) -> io::Result<usize> {
        self.os.read(self.socket, into).map_err(error)
    }

    fn write(&self, data: &[u8]) -> io::Result<usize> {
        self.os.write(self.socket, data).map_err(error)
    }

    fn end(&self) {
        // The app may have closed its side already.
        let _ = self.os.shutdown(self.socket, SHUT_RDWR);
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        // Nobody else has this number.
        let _ = self.os.close(self.socket);
    }
}

fn error(e: Errno) -> io::Error {
    io::Error::other(e.message())
}

fn connect(os: &Os, port: u16) -> Result<Fd, Errno> {
    let mut result = Err(Errno::ECONNREFUSED);
    for (family, ip) in [(AF_INET, Ipv4Addr::LOCALHOST.into()), (AF_INET6, Ipv6Addr::LOCALHOST.into())] {
        let socket = os.socket(family, SOCK_STREAM | SOCK_CLOEXEC, 0)?;
        match os.connect(socket, &SocketAddr::new(ip, port).into()) {
            Ok(()) => return Ok(socket),
            Err(e) => {
                let _ = os.close(socket);
                result = Err(e);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use bareapk_os::{OsConfig, SockAddr};

    use super::*;

    /// A server of the session that answers one request with the text of the request in capital letters.
    fn serve(os: &Arc<Os>) -> u16 {
        let socket = os.socket(AF_INET, SOCK_STREAM, 0).unwrap();
        os.bind(socket, &SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into()).unwrap();
        os.listen(socket, 4).unwrap();
        let SockAddr::Inet(at) = os.getsockname(socket).unwrap() else { panic!("a port has an address") };
        let os = os.clone();
        std::thread::spawn(move || {
            let (one, _) = os.accept(socket, 0).unwrap();
            let mut block = [0; 1000];
            let count = os.read(one, &mut block).unwrap();
            os.write(one, &block[..count].to_ascii_uppercase()).unwrap();
            os.close(one).unwrap();
            os.close(socket).unwrap();
        });
        at.port()
    }

    #[test]
    fn pages_reach_servers_of_the_session() {
        let os = Os::new(OsConfig::default()).unwrap();
        let ports = Ports::new(&os);
        let port = serve(&os);
        assert!(ports.is_open(port) && !ports.is_open(1) && ports.connect(1).is_none());
        let stream = ports.connect(port).unwrap();
        assert_eq!(stream.write(b"hello").unwrap(), 5);
        let mut block = [0; 9];
        assert_eq!((stream.read(&mut block).unwrap(), &block[..5]), (5, &b"HELLO"[..]));
        assert_eq!(stream.read(&mut block).unwrap(), 0);
        stream.end();
    }
}
