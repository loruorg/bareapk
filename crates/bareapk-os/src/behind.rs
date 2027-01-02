//! Work for the disk that goes on behind an app which has waited long enough.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::errno::Result;
use crate::fs::native::{self, write_contents};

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

    /// Does work that nobody waits for, and whose errors nobody hears.
    pub fn go_on(&self, work: Work) -> Result<()> {
        self.push(work, sync_channel(1).0)
    }

    fn is_busy(&self) -> bool {
        self.0.lock().has_thread
    }

    fn push(&self, work: Work, tell: SyncSender<Result<()>>) -> Result<()> {
        if !native::HAS_DISK {
            return work();
        }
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

/// Files on their way to the disk, each with its newest text.
type Texts = Mutex<HashMap<PathBuf, Arc<Vec<u8>>>>;

static SAVES: LazyLock<Behind> = LazyLock::new(Behind::default);
static TEXTS: LazyLock<Texts> = LazyLock::new(Texts::default);

/// Writes a small file behind the caller, who may hold locks and run code of an app. Each is whole: a computer that loses its
/// power has the old one or the new one. While a file waits for the disk, a newer text takes the place of the older one.
pub fn save(file: impl Into<PathBuf>, text: Vec<u8>) {
    let file = file.into();
    if TEXTS.lock().insert(file.clone(), Arc::new(text)).is_some() {
        // The work for this file has not ended, and it looks for a newer text before it does.
        return;
    }
    // Nobody waits for the result.
    let _ = SAVES.push(Box::new(move || write_newest(&file).map_err(Into::into)), sync_channel(1).0);
}

/// Does other work with files behind the caller, after what is on its way already. [`wait_for_saves`] waits for it too.
pub fn work_behind(work: impl FnOnce() + Send + 'static) {
    let work = Box::new(move || {
        work();
        Ok(())
    });
    let _ = SAVES.push(work, sync_channel(1).0);
}

/// The text of a file that is still on its way from [`save`] to the disk. Whoever reads a file again asks here first.
pub fn on_its_way(file: &Path) -> Option<Arc<Vec<u8>>> {
    TEXTS.lock().get(file).cloned()
}

/// Returns when all files from [`save`] are there and the work from [`work_behind`] is done, or after `limit`. For the end of a
/// process.
pub fn wait_for_saves(limit: Duration) {
    let end = Instant::now() + limit;
    // The thread is only there while there is work, and work can bring more of it.
    while SAVES.is_busy() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        // The work is empty and gives no error.
        let _ = SAVES.work(left, Box::new(|| Ok(())));
    }
}

fn write_newest(file: &Path) -> std::io::Result<()> {
    loop {
        let Some(text) = on_its_way(file) else { return Ok(()) };
        let done = write_whole(file, &text);
        if let Err(e) = &done {
            eprintln!("the next session has an older {}: {e}", file.display());
        }
        let mut texts = TEXTS.lock();
        if texts.get(file).is_some_and(|newest| Arc::ptr_eq(newest, &text)) {
            texts.remove(file);
            return done;
        }
    }
}

fn write_whole(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let mut name = file.as_os_str().to_owned();
    name.push(".partial");
    let partial = PathBuf::from(name);
    let mut out = std::fs::File::create(&partial)?;
    out.write_all(text)?;
    // The new name comes to the disk after the contents, also without a wait for the journal.
    if !write_contents(&out) {
        out.sync_all()?;
    }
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
    fn a_text_is_there_before_the_disk_has_it() {
        let folder = tempfile::tempdir().unwrap();
        let files: Vec<_> = (0..4).map(|n| folder.path().join(format!("{n}.json"))).collect();
        for round in 0..50 {
            for file in &files {
                let text = format!("round {round}").into_bytes();
                save(file, text.clone());
                let seen = on_its_way(file).map_or_else(|| std::fs::read(file).unwrap(), |t| t.to_vec());
                assert_eq!(seen, text);
            }
        }
        wait_for_saves(Duration::from_secs(20));
        for file in &files {
            assert_eq!(on_its_way(file), None);
            assert_eq!(std::fs::read(file).unwrap(), b"round 49");
        }
    }

    #[test]
    fn work_can_bring_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("late.json");
        let own = file.clone();
        work_behind(move || {
            std::thread::sleep(Duration::from_millis(50));
            save(own, b"late".to_vec());
        });
        wait_for_saves(Duration::from_secs(20));
        assert_eq!(std::fs::read(&file).unwrap(), b"late");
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
        while behind.is_busy() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
