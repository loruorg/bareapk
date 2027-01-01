//! The port that clients connect to.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use bareapk_control::LogLevel;
use bareapk_shell::{Device, User};
use parking_lot::Mutex;

use crate::link::Link;
use crate::{Keys, console};

/// More clients than any person has tools. The next one is refused.
const MOST_CLIENTS: usize = 32;
/// Pause after a failed `accept`, for example when the computer has no descriptors left.
const REST: Duration = Duration::from_millis(100);

/// What all connections of a server share.
pub(crate) struct Shared {
    pub device: Arc<dyn Device>,
    pub keys: Keys,
    /// `adb root` was used.
    pub is_root: AtomicBool,
    clients: Mutex<Vec<TcpStream>>,
    stopped: AtomicBool,
}

impl Shared {
    /// The user of commands and files.
    pub fn user(&self) -> User {
        if self.is_root.load(Ordering::Relaxed) { User::ROOT } else { User::SHELL }
    }
}

/// What is done for a client until it goes.
type Serve = fn(&TcpStream, &Arc<Shared>) -> io::Result<()>;

/// A device that `adb connect` finds. It ends when the value is dropped.
///
/// At an odd port from 5555 to 5585 it is an emulator for `adb`, with a name such as `emulator-5554` and a console at the port
/// below.
pub struct Server {
    address: SocketAddr,
    shared: Arc<Shared>,
    listening: Vec<(SocketAddr, JoinHandle<()>)>,
}

impl Server {
    /// Listens on an address of this computer. Port 0 takes a free one.
    pub fn start(address: SocketAddr, keys: Keys, device: Arc<dyn Device>) -> io::Result<Server> {
        let listener = TcpListener::bind(address)?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            device,
            keys,
            is_root: AtomicBool::new(false),
            clients: Mutex::default(),
            stopped: AtomicBool::new(false),
        });
        let mut server = Server { address, shared, listening: Vec::new() };
        server.listen("adb", listener, Link::serve)?;
        match console::listen(address, &server.shared.keys.console) {
            Some(Ok(listener)) => {
                server.listen("adb console", listener, |client, shared| console::serve(client, shared))?;
                console::announce(address.port());
            }
            Some(Err(error)) => {
                let text = format!(
                    "no console beside port {}, so `adb emu` cannot be used: {error}",
                    address.port()
                );
                server.shared.device.log(LogLevel::Warn, "adb", &text);
            }
            None => {}
        }
        Ok(server)
    }

    fn listen(&mut self, name: &str, listener: TcpListener, serve: Serve) -> io::Result<()> {
        let address = listener.local_addr()?;
        let shared = self.shared.clone();
        let thread = crate::link::spawn(name, move || accept(&listener, &shared, serve))?;
        self.listening.push((address, thread));
        Ok(())
    }

    /// The address for `adb connect`.
    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        for client in self.shared.clients.lock().drain(..) {
            let _ = client.shutdown(Shutdown::Both);
        }
        for (mut address, thread) in self.listening.drain(..) {
            // `accept` has no other way to learn that it is over.
            if address.ip().is_unspecified() {
                address.set_ip(if address.is_ipv4() {
                    Ipv4Addr::LOCALHOST.into()
                } else {
                    Ipv6Addr::LOCALHOST.into()
                });
            }
            let is_awake = TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok();
            // The port is free when this returns.
            if is_awake || thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>, serve: Serve) {
    for client in listener.incoming() {
        if shared.stopped.load(Ordering::Acquire) {
            return;
        }
        let kept = client.and_then(|client| {
            client.set_nodelay(true)?;
            Ok((client.try_clone()?, client))
        });
        let Ok((kept, client)) = kept else {
            std::thread::sleep(REST);
            continue;
        };
        let Ok(name) = client.peer_addr() else { continue };
        {
            let mut clients = shared.clients.lock();
            if clients.len() >= MOST_CLIENTS {
                continue;
            }
            clients.push(kept);
        }
        let served = shared.clone();
        let started = crate::link::spawn("adb client", move || {
            // The client sees the reason as a lost connection. There is nobody else to tell.
            let _ = serve(&client, &served);
            let _ = client.shutdown(Shutdown::Both);
            served.clients.lock().retain(|c| c.peer_addr().is_ok_and(|address| address != name));
        });
        if started.is_err() {
            shared.clients.lock().retain(|c| c.peer_addr().is_ok_and(|address| address != name));
        }
    }
}
