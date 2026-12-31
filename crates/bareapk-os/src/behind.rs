//! Work for the disk that goes on behind an app which has waited long enough.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use parking_lot::Mutex;

use crate::errno::Result;

type Work = Box<dyn FnOnce() -> Result<()> + Send>;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<(Work, SyncSender<Result<()>>)>,
    has_thread: bool,
}

/// Does its work one after the other, on a thread that is only there while there is some.
#[derive(Default)]
pub(crate) struct Behind(Arc<Mutex<Queue>>);

impl Behind {
    /// Returns when the work is done, or after `limit`. Then the work goes on, and nobody hears of its errors: the app has
    /// gone on too.
    pub fn work(&self, limit: Duration, work: Work) -> Result<()> {
        let (tell, told) = sync_channel(1);
        self.push(work, tell)?;
        told.recv_timeout(limit).unwrap_or(Ok(()))
    }

    fn push(&self, work: Work, tell: SyncSender<Result<()>>) -> Result<()> {
        let mut queue = self.0.lock();
        if !queue.has_thread {
            let own = self.0.clone();
            let thread = std::thread::Builder::new().name("disk".into());
            if thread.spawn(move || run(&own)).is_err() {
                drop(queue);
                return work();
            }
            queue.has_thread = true;
        }
        queue.waiting.push_back((work, tell));
        Ok(())
    }
}

static SAVES: LazyLock<Behind> = LazyLock::new(Behind::default);

/// Writes a small file behind the caller, who may hold locks and run code of an app. Files get to the disk in the order of the
/// calls. Each is whole: a computer that loses its power has the old one or the new one.
pub fn save(file: impl Into<PathBuf>, text: Vec<u8>) {
    let file = file.into();
    let work = move || {
        let done = write_whole(&file, &text);
        if let Err(e) = &done {
            eprintln!("the next session has an older {}: {e}", file.display());
        }
        done.map_err(Into::into)
    };
    // Nobody waits for the result.
    let _ = SAVES.push(Box::new(work), sync_channel(1).0);
}

/// Returns when all files from [`save`] are there, or after `limit`. For the end of a session, and for whoever reads them again.
pub fn wait_for_saves(limit: Duration) {
    // The thread is only there while there is work.
    if !SAVES.0.lock().has_thread {
        return;
    }
    // The work is empty and gives no error.
    let _ = SAVES.work(limit, Box::new(|| Ok(())));
}

fn write_whole(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let mut name = file.as_os_str().to_owned();
    name.push(".partial");
    let partial = PathBuf::from(name);
    let mut out = std::fs::File::create(&partial)?;
    out.write_all(text)?;
    out.sync_all()?;
    std::fs::rename(&partial, file)
}

fn run(queue: &Mutex<Queue>) {
    loop {
        let next = {
            let mut queue = queue.lock();
            let next = queue.waiting.pop_front();
            queue.has_thread = next.is_some();
            next
        };
        let Some((work, tell)) = next else { return };
        // Nobody may listen any more.
        let _ = tell.send(work());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::errno::Errno;

    #[test]
    fn saved_files_are_whole_and_the_last_wins() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("names.json");
        for n in 0..20 {
            save(&file, format!("[{n}]").into_bytes());
        }
        // This folder is missing. The error stops nobody after it.
        save(folder.path().join("none/a"), Vec::new());
        save(folder.path().join("b"), b"b".to_vec());
        wait_for_saves(Duration::from_secs(20));
        assert_eq!(std::fs::read(&file).unwrap(), b"[19]");
        let mut names: Vec<_> =
            std::fs::read_dir(folder.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["b", "names.json"]);
    }

    #[test]
    fn slow_work_goes_on_in_order() {
        let (behind, done) = (Behind::default(), Arc::new(Mutex::new(Vec::new())));
        let work = |name: u32, takes: u64, result| -> Work {
            let done = done.clone();
            Box::new(move || {
                std::thread::sleep(Duration::from_millis(takes));
                done.lock().push(name);
                result
            })
        };
        let long = Duration::from_secs(20);
        assert_eq!(behind.work(long, work(1, 0, Ok(()))), Ok(()));
        assert_eq!(behind.work(long, work(2, 0, Err(Errno::EIO))), Err(Errno::EIO));
        let start = Instant::now();
        assert_eq!(behind.work(Duration::from_millis(20), work(3, 1000, Err(Errno::EIO))), Ok(()));
        assert!(start.elapsed() < Duration::from_millis(900), "{:?}", start.elapsed());
        assert_eq!(*done.lock(), [1, 2]);
        // The next one waits for its turn.
        assert_eq!(behind.work(long, work(4, 0, Ok(()))), Ok(()));
        assert_eq!(*done.lock(), [1, 2, 3, 4]);
        while behind.0.lock().has_thread {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
