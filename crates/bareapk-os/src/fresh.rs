//! The first moments of an app that has no data yet.
//!
//! A phone installs an app before it starts it, and then a new database of the app is on the disk within milliseconds. Here
//! the first start unpacks the app at the same time, and on a busy disk one `fsync` can take many seconds. An app that shows
//! what its database has would show its first page before that. Nothing of the person is there yet that a power cut could take
//! away, so these files go to the disk behind the app.

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::behind::Behind;
use crate::errno::Result;
use crate::file::OpenFile;
use crate::fs::host::HostFile;
use crate::fs::native;
use crate::{Os, fs};

const FIRST_MOMENTS: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Later {
    files: Vec<Arc<File>>,
    /// Somebody is about to take the files.
    is_planned: bool,
}

pub(crate) struct Fresh {
    until: Instant,
    later: Mutex<Later>,
    /// Who brings files to the disk has it, so that others can wait for the end of that.
    turn: Mutex<()>,
    is_over: AtomicBool,
    sync: fn(&File) -> Result<()>,
}

impl Fresh {
    fn new(time: Duration, sync: fn(&File) -> Result<()>) -> Arc<Fresh> {
        let (later, turn, is_over) = Default::default();
        Arc::new(Fresh { until: Instant::now() + time, later, turn, is_over, sync })
    }

    /// Takes a file that somebody wants on the disk. False when the first moments are over. Then all files from before are on
    /// the disk, so what follows is in order.
    fn take(self: &Arc<Fresh>, file: &Arc<File>, behind: &Behind) -> Result<bool> {
        if self.is_over.load(Ordering::Acquire) {
            return Ok(false);
        }
        if Instant::now() >= self.until {
            self.sync_all()?;
            self.is_over.store(true, Ordering::Release);
            return Ok(false);
        }
        let is_planned = {
            let mut later = self.later.lock();
            if !later.files.iter().any(|known| Arc::ptr_eq(known, file)) {
                later.files.push(file.clone());
            }
            std::mem::replace(&mut later.is_planned, true)
        };
        if !is_planned {
            let own = self.clone();
            behind.go_on(Box::new(move || own.sync_all()))?;
        }
        Ok(true)
    }

    fn sync_all(&self) -> Result<()> {
        let _turn = self.turn.lock();
        let files = std::mem::take(&mut *self.later.lock()).files;
        files.iter().try_for_each(|file| (self.sync)(file))
    }
}

impl Os {
    /// Says that the app starts for the first time and has no data.
    pub fn begin_fresh(&self) {
        let _ = self.fresh.set(Fresh::new(FIRST_MOMENTS, |file| native::sync(file, false)));
    }

    /// True for a file that goes to the disk without the caller.
    pub(crate) fn syncs_behind(&self, file: &OpenFile) -> Result<bool> {
        let Some(fresh) = self.fresh.get() else { return Ok(false) };
        let host = file.object.as_any().downcast_ref::<HostFile>().and_then(fs::host::HostFile::on_disk);
        host.map_or(Ok(false), |host| fresh.take(host, &self.behind))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn file(name: &str) -> Arc<File> {
        let path = std::env::temp_dir().join(format!("bareapk-fresh-{}-{name}", std::process::id()));
        let file = File::create(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        Arc::new(file)
    }

    #[test]
    fn the_first_files_go_to_the_disk_behind_the_app() {
        static DONE: AtomicUsize = AtomicUsize::new(0);
        static DISK: Mutex<()> = Mutex::new(());
        let sync = |_: &File| {
            drop(DISK.lock());
            DONE.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let (fresh, behind) = (Fresh::new(Duration::from_secs(60), sync), Behind::default());
        let (one, two) = (file("one"), file("two"));
        let busy = DISK.lock();
        for file in [&one, &two, &one, &two] {
            assert_eq!(fresh.take(file, &behind), Ok(true));
        }
        assert_eq!(DONE.load(Ordering::SeqCst), 0);
        drop(busy);
        let end = Instant::now() + Duration::from_secs(20);
        while !fresh.later.lock().files.is_empty() || DONE.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < end, "the files do not come to the disk");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn afterwards_all_files_from_before_are_on_the_disk() {
        static DONE: AtomicUsize = AtomicUsize::new(0);
        let sync = |_: &File| {
            std::thread::sleep(Duration::from_millis(20));
            DONE.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let (fresh, behind) = (Fresh::new(Duration::from_millis(200), sync), Behind::default());
        let (one, two) = (file("three"), file("four"));
        // A computer that stands still for so long would be a reason for the other answer.
        let early = [&one, &two].map(|file| fresh.take(file, &behind) == Ok(true));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(fresh.take(&one, &behind), Ok(false));
        let expected = early.iter().filter(|was_early| **was_early).count();
        assert!(DONE.load(Ordering::SeqCst) >= expected);
        let before = DONE.load(Ordering::SeqCst);
        assert_eq!(fresh.take(&two, &behind), Ok(false));
        assert_eq!(DONE.load(Ordering::SeqCst), before);
    }
}
