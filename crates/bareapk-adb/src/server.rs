//! The port that clients connect to.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use bareapk_shell::{Device, User};
use parking_lot::Mutex;

use crate::Keys;
use crate::link::Link;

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

/// A device that `adb connect` finds. It ends when the value is dropped.
pub struct Server {
    address: SocketAddr,
    shared: Arc<Shared>,
    listening: Option<JoinHandle<()>>,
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
        let served = shared.clone();
        let listening = crate::link::spawn("adb", move || accept(&listener, &served))?;
        Ok(Server { address, shared, listening: Some(listening) })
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
        // `accept` has no other way to learn that it is over.
        let mut address = self.address;
        if address.ip().is_unspecified() {
            address.set_ip(if address.is_ipv4() {
                Ipv4Addr::LOCALHOST.into()
            } else {
                Ipv6Addr::LOCALHOST.into()
            });
        }
        let is_awake = TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok();
        // The port is free when this returns.
        if let Some(listening) = self.listening.take().filter(|thread| is_awake || thread.is_finished()) {
            let _ = listening.join();
        }
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>) {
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
            let _ = Link::serve(&client, &served);
            let _ = client.shutdown(Shutdown::Both);
            served.clients.lock().retain(|c| c.peer_addr().is_ok_and(|address| address != name));
        });
        if started.is_err() {
            shared.clients.lock().retain(|c| c.peer_addr().is_ok_and(|address| address != name));
        }
    }
}
