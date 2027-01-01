//! What all connections to one file share: locks and the index of the write-ahead log.
//!
//! The locks hold between connections of this program with the same [`Vfs`]. A session is the only one that uses its files, and all
//! processes of its app have the same.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::{Condvar, Mutex, MutexGuard};

use super::wal::Wal;
use crate::error::{Error, Result, code};
use crate::vfs::Vfs;

#[derive(Default)]
pub(crate) struct Inner {
    /// Connections that read the file in rollback mode.
    pub readers: Vec<u64>,
    /// The connection that changes the file.
    pub writer: Option<u64>,
    /// The writer waits for the readers to go, and no new one comes.
    pub pending: bool,
    /// Counts commits, so that a connection knows if its pages are still good.
    pub version: u64,
    /// The log, while the file is in that mode.
    pub wal: Option<Wal>,
    pub connections: usize,
    /// What a crash has left is undone.
    pub ready: bool,
}

#[derive(Default)]
pub(crate) struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
}

/// Gives up waiting after a time, or when somebody interrupts the statement.
#[derive(Clone, Copy)]
pub(crate) struct Patience<'a> {
    pub time: Duration,
    pub interrupted: &'a std::sync::atomic::AtomicBool,
}

type Files = Mutex<HashMap<(usize, String, u64), Weak<Shared>>>;

fn files() -> &'static Files {
    static FILES: std::sync::OnceLock<Files> = std::sync::OnceLock::new();
    FILES.get_or_init(Files::default)
}

impl Shared {
    /// The shared state of a file.
    pub fn of(vfs: &Arc<dyn Vfs>, full_path: &str, identity: u64) -> Arc<Shared> {
        let mut all = files().lock();
        all.retain(|_, s| s.strong_count() > 0);
        let key = (vfs.identity(), full_path.to_owned(), identity);
        if let Some(known) = all.get(&key).and_then(Weak::upgrade) {
            return known;
        }
        let new = Arc::new(Shared::default());
        all.insert(key, Arc::downgrade(&new));
        new
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock()
    }

    /// Lets others look again at what they wait for.
    pub fn wake(&self) {
        self.changed.notify_all();
    }

    /// Waits until `ready` gives something.
    pub fn wait_for<R>(
        &self,
        patience: Patience<'_>,
        mut ready: impl FnMut(&mut Inner) -> Result<Option<R>>,
    ) -> Result<R> {
        let start = std::time::Instant::now();
        let mut inner = self.inner.lock();
        loop {
            if let Some(done) = ready(&mut inner)? {
                return Ok(done);
            }
            if patience.interrupted.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(Error::new(code::INTERRUPT, "interrupted"));
            }
            let Some(left) = patience.time.checked_sub(start.elapsed()).filter(|t| !t.is_zero()) else {
                return Err(Error::new(code::BUSY, "database is locked"));
            };
            // An interruption does not notify, so nobody sleeps for long.
            self.changed.wait_for(&mut inner, left.min(Duration::from_millis(20)));
        }
    }
}
