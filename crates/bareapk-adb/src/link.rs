//! A connection with one client: the greeting, and the streams on it.

use std::collections::HashMap;
use std::io;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::thread::JoinHandle;

use bareapk_shell::Device;
use parking_lot::Mutex;

use crate::server::Shared;
use crate::services::{self, reverse};
use crate::stream::Stream;
use crate::turns::Turns;
use crate::wire::{self, Command, MAX_DATA, Message, VERSION};

/// What this side can do beyond the first version of the protocol.
const FEATURES: &str = "shell_v2,cmd,stat_v2,ls_v2,fixed_push_mkdir,fixed_push_symlink_timestamp,sendrecv_v2";
/// First arguments of `AUTH`.
const TOKEN: u32 = 1;
const SIGNATURE: u32 = 2;
/// Clients that keep a wrong key stop long before this.
const MOST_ATTEMPTS: usize = 64;
/// More streams than any tool opens at once.
const MOST_STREAMS: usize = 1024;
/// Threads here call the kernel and the shell of the device, which need little stack.
const STACK: usize = 512 << 10;

/// Starts a named thread.
pub(crate) fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.into()).stack_size(STACK).spawn(work)
}

/// A client whose key is right. The device hears when it comes and when it goes.
struct Connected(Arc<dyn Device>);

impl Connected {
    fn new(device: &Arc<dyn Device>) -> Self {
        device.connected(true);
        Self(device.clone())
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.connected(false);
    }
}

pub(crate) struct Link {
    pub shared: Arc<Shared>,
    pub reverse: reverse::Table,
    socket: Mutex<TcpStream>,
    most_data: AtomicUsize,
    streams: Mutex<HashMap<u32, Arc<Stream>>>,
    next: AtomicU32,
    /// Tools open several connections with one socket of the device, and know them by their order.
    connects: Turns,
}

impl Link {
    /// Talks to a client until it goes.
    pub fn serve(socket: &TcpStream, shared: &Arc<Shared>) -> io::Result<()> {
        let link = Arc::new(Link {
            shared: shared.clone(),
            reverse: reverse::Table::default(),
            socket: Mutex::new(socket.try_clone()?),
            most_data: AtomicUsize::new(4096),
            streams: Mutex::default(),
            next: AtomicU32::new(1),
            connects: Turns::default(),
        });
        let mut socket = socket;
        let result = link.greet(&mut socket).and_then(|()| {
            let _connected = Connected::new(&shared.device);
            loop {
                link.obey(wire::read(&mut socket)?)?;
            }
        });
        let streams: Vec<_> = link.streams.lock().drain().collect();
        for (_, stream) in streams {
            stream.on_close();
        }
        link.reverse.clear(&link.shared.device.os());
        result
    }

    /// Ends the connection. The client connects again when it wants more.
    pub fn hang_up(&self) {
        let _ = self.socket.lock().shutdown(std::net::Shutdown::Both);
    }

    pub fn most_data(&self) -> usize {
        self.most_data.load(Ordering::Relaxed)
    }

    pub fn send(&self, command: Command, first: u32, second: u32, data: &[u8]) -> io::Result<()> {
        wire::write(&mut *self.socket.lock(), command, first, second, data)
    }

    /// Forgets a stream that has ended.
    pub fn forget(&self, local: u32) {
        self.streams.lock().remove(&local);
    }

    /// Opens a stream to a service of the client's computer.
    pub fn open(self: &Arc<Self>, service: &str) -> io::Result<Arc<Stream>> {
        let stream = self.add(None)?;
        self.send(Command::Open, stream.0, 0, format!("{service}\0").as_bytes())?;
        Ok(stream.1)
    }

    fn add(self: &Arc<Self>, remote: Option<u32>) -> io::Result<(u32, Arc<Stream>)> {
        let mut streams = self.streams.lock();
        if streams.len() >= MOST_STREAMS {
            return Err(io::Error::other("too many streams are open"));
        }
        let local = loop {
            let number = self.next.fetch_add(1, Ordering::Relaxed);
            if number != 0 && !streams.contains_key(&number) {
                break number;
            }
        };
        let stream = Stream::new(self, local, remote);
        streams.insert(local, stream.clone());
        Ok((local, stream))
    }

    /// The first messages: who is there, and may this client connect.
    fn greet(&self, socket: &mut impl io::Read) -> io::Result<()> {
        let hello = loop {
            let message = wire::read(socket)?;
            if message.command == Command::Connect {
                break message;
            }
        };
        self.most_data.store((hello.second as usize).clamp(4096, MAX_DATA), Ordering::Relaxed);
        if !self.shared.keys.is_open() {
            self.check_key(socket)?;
        }
        let os = self.shared.device.os();
        let property = |name: &str| os.property(name).unwrap_or_default().replace([';', '='], "_");
        let banner = format!(
            "device::ro.product.name={};ro.product.model={};ro.product.device={};features={FEATURES}",
            property("ro.product.name"),
            property("ro.product.model"),
            property("ro.product.device"),
        );
        self.send(Command::Connect, VERSION, MAX_DATA as u32, banner.as_bytes())
    }

    fn check_key(&self, socket: &mut impl io::Read) -> io::Result<()> {
        for _ in 0..MOST_ATTEMPTS {
            let mut token = [0; 20];
            getrandom::fill(&mut token).map_err(io::Error::other)?;
            self.send(Command::Auth, TOKEN, 0, &token)?;
            // After its last key the client sends the public one, for a person to accept, and then waits. A device
            // that accepts nobody new lets it wait, so that `adb devices` says "unauthorized".
            let answer = loop {
                let message = wire::read(socket)?;
                if message.command == Command::Auth && message.first == SIGNATURE {
                    break message.data;
                }
            };
            if self.shared.keys.has_signed(&token, &answer) {
                return Ok(());
            }
        }
        Err(io::ErrorKind::PermissionDenied.into())
    }

    fn obey(self: &Arc<Self>, message: Message) -> io::Result<()> {
        let Message { command, first, second, data } = message;
        let find = |number: u32| self.streams.lock().get(&number).cloned();
        match command {
            Command::Open => {
                let end = data.iter().position(|&byte| byte == 0).unwrap_or(data.len());
                let service = String::from_utf8_lossy(&data[..end]).into_owned();
                let Ok((local, stream)) = self.add(Some(first)) else {
                    return self.send(Command::Close, 0, first, &[]);
                };
                let link = self.clone();
                let turn = services::connects(&service).then(|| self.connects.next());
                let started = spawn("adb service", move || {
                    services::run(&link, &service, (local, first), &stream, turn);
                });
                if started.is_err() {
                    self.forget(local);
                    self.send(Command::Close, 0, first, &[])?;
                }
            }
            Command::Okay => {
                if let Some(stream) = find(second) {
                    stream.on_okay(first);
                }
            }
            Command::Write => match find(second) {
                Some(stream) if stream.on_data(&data) => self.send(Command::Okay, second, first, &[])?,
                Some(_) => {}
                // The stream ended while this message was on its way.
                None => self.send(Command::Close, second, first, &[])?,
            },
            Command::Close => {
                let gone = self.streams.lock().remove(&second);
                if let Some(stream) = gone {
                    stream.on_close();
                }
            }
            Command::Connect | Command::Auth => {}
        }
        Ok(())
    }
}
