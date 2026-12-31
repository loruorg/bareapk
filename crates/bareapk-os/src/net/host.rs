//! Sockets of the host, and the thread that hears when they become ready.
//!
//! The thread arms a socket only while somebody waits for it. Whether a socket is ready is always asked from the host, so the
//! thread can wake too often but never too rarely.

use std::collections::HashMap;
use std::io;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use polling::{Event, Events, Poller};
use socket2::Socket;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::mem::Use;
use crate::wait::WaitQueue;

struct Shared {
    poller: Poller,
    sources: Mutex<HashMap<usize, Weak<HostSocket>>>,
    stop: AtomicBool,
}

pub(crate) struct Reactor {
    shared: Arc<Shared>,
    next: AtomicUsize,
}

impl Drop for Reactor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        // Without the message the thread would sleep until the process ends, which harms nobody.
        let _ = self.shared.poller.notify();
    }
}

impl Reactor {
    /// The reactor of the session. It runs as long as there is a socket of the host.
    pub fn of(os: &Os) -> Result<Arc<Reactor>> {
        let mut slot = os.net.reactor.lock();
        if let Some(r) = slot.upgrade() {
            return Ok(r);
        }
        let shared = Arc::new(Shared {
            poller: Poller::new()?,
            sources: Mutex::default(),
            stop: AtomicBool::new(false),
        });
        let inner = shared.clone();
        std::thread::Builder::new().name("net".to_owned()).spawn(move || work(&inner))?;
        let r = Arc::new(Reactor { shared, next: AtomicUsize::new(1) });
        *slot = Arc::downgrade(&r);
        Ok(r)
    }
}

fn work(shared: &Shared) {
    let mut events = Events::new();
    while !shared.stop.load(Ordering::SeqCst) {
        events.clear();
        match shared.poller.wait(&mut events, None) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // Nothing can wake a waiter any more. That must not pass in silence.
            Err(e) => panic!("the host gives no events for sockets: {e}"),
            Ok(_) => {}
        }
        for e in events.iter() {
            let socket = shared.sources.lock().get(&e.key).and_then(Weak::upgrade);
            if let Some(s) = socket {
                s.heard(e.readable, e.writable);
            }
        }
    }
}

/// A socket of the host that never blocks by itself.
pub(crate) struct HostSocket {
    pub socket: Socket,
    queue: Arc<WaitQueue>,
    reactor: Arc<Reactor>,
    key: usize,
    /// What the thread listens for: input, output.
    armed: Mutex<(bool, bool)>,
    /// `POLLIN` and `POLLOUT` as they were at the last look. The thread is not asked about what is ready already.
    ready: AtomicU32,
}

impl HostSocket {
    pub fn new(os: &Os, socket: Socket, queue: Arc<WaitQueue>) -> Result<Arc<HostSocket>> {
        socket.set_nonblocking(true)?;
        let reactor = Reactor::of(os)?;
        let key = reactor.next.fetch_add(1, Ordering::Relaxed);
        let new = Arc::new(HostSocket {
            socket,
            queue,
            key,
            armed: Mutex::new((false, false)),
            ready: AtomicU32::new(0),
            reactor,
        });
        let shared = &new.reactor.shared;
        shared.sources.lock().insert(key, Arc::downgrade(&new));
        // SAFETY: `drop` takes the socket out of the poller before the socket is closed.
        unsafe { shared.poller.add(&new.socket, Event::none(key)) }?;
        Ok(new)
    }

    fn heard(&self, input: bool, output: bool) {
        let mut armed = self.armed.lock();
        // One event ends all of the interest. What has not come yet is asked for again.
        *armed = (armed.0 && !input, armed.1 && !output);
        self.arm(*armed);
        drop(armed);
        let bits = if input { POLLIN } else { 0 } | if output { POLLOUT } else { 0 };
        self.ready.fetch_or(bits, Ordering::SeqCst);
        self.queue.notify();
    }

    fn arm(&self, (input, output): (bool, bool)) {
        if (input || output)
            && let Err(e) =
                self.reactor.shared.poller.modify(&self.socket, Event::new(self.key, input, output))
        {
            debug_assert!(false, "a socket is not in the poller: {e}");
        }
    }

    /// Asks the thread to wake the waiters when one of these events comes.
    pub fn watch(&self, events: u32) {
        let missing = events & !self.ready.load(Ordering::SeqCst);
        let mut armed = self.armed.lock();
        let input = missing & (POLLIN | POLLRDNORM | POLLRDHUP | POLLPRI) != 0;
        let want = (armed.0 || input, armed.1 || missing & (POLLOUT | POLLWRNORM) != 0);
        if want != *armed {
            *armed = want;
            self.arm(want);
        }
    }

    /// An operation said that it would block. The next event is waited for.
    pub fn blocked(&self, event: u32) {
        self.ready.fetch_and(!event, Ordering::SeqCst);
        self.watch(event);
    }

    /// Asks the host which events are there now.
    pub fn poll(&self) -> u32 {
        let mut got = host_poll(&self.socket);
        self.ready.fetch_and(!(POLLIN | POLLOUT) | got, Ordering::SeqCst);
        self.ready.fetch_or(got & (POLLIN | POLLOUT), Ordering::SeqCst);
        if got & POLLIN != 0 {
            got |= POLLRDNORM;
        }
        if got & POLLOUT != 0 {
            got |= POLLWRNORM;
        }
        got
    }

    /// True when the other side has sent its end and nothing is left to read.
    pub fn at_end(&self) -> bool {
        matches!(self.socket.peek(&mut [MaybeUninit::uninit()]), Ok(0))
    }

    pub fn receive(&self, buf: &mut [u8], peek: bool) -> io::Result<(usize, Option<std::net::SocketAddr>)> {
        let _use = Use::of(buf);
        // SAFETY: the bytes are initialized, and the socket only writes to them.
        let raw = unsafe { &mut *(std::ptr::from_mut(buf) as *mut [MaybeUninit<u8>]) };
        let r = if peek { self.socket.peek_from(raw) } else { self.socket.recv_from(raw) };
        r.map(|(n, from)| (n, from.as_socket()))
    }
}

impl Drop for HostSocket {
    fn drop(&mut self) {
        let shared = &self.reactor.shared;
        shared.sources.lock().remove(&self.key);
        let removed = shared.poller.delete(&self.socket);
        debug_assert!(removed.is_ok(), "{removed:?}");
    }
}

#[cfg(unix)]
fn host_poll(socket: &Socket) -> u32 {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN | libc::POLLOUT | libc::POLLPRI,
        revents: 0,
    };
    // SAFETY: `p` is one valid entry.
    let n = unsafe { libc::poll(&mut p, 1, 0) };
    // These five numbers are the same on all systems with `poll`.
    if n > 0 { p.revents as u32 & (POLLIN | POLLOUT | POLLPRI | POLLERR | POLLHUP) } else { 0 }
}

#[cfg(windows)]
fn host_poll(socket: &Socket) -> u32 {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock as w;
    let mut p = w::WSAPOLLFD {
        fd: socket.as_raw_socket() as usize,
        events: w::POLLRDNORM | w::POLLWRNORM,
        revents: 0,
    };
    // SAFETY: `p` is one valid entry.
    let n = unsafe { w::WSAPoll(&mut p, 1, 0) };
    if n <= 0 {
        return 0;
    }
    let bit = |host: i16, guest: u32| if p.revents & host != 0 { guest } else { 0 };
    bit(w::POLLRDNORM, POLLIN)
        | bit(w::POLLWRNORM, POLLOUT)
        | bit(w::POLLERR, POLLERR | POLLOUT)
        | bit(w::POLLHUP, POLLHUP | POLLIN)
}

/// A call that is under way says so in different ways.
pub(crate) fn in_progress(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::WouldBlock
        || Errno::from(io::Error::from_raw_os_error(e.raw_os_error().unwrap_or(0))) == Errno::EINPROGRESS
}
