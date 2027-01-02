//! Keeps the translations of libraries in files, so that the next session translates nothing.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use bareapk_os::Stat;
use sha2::{Digest, Sha256};

use crate::engine::Shared;
use crate::process::Process;
use crate::user;

/// How long threads must have translated almost nothing before the files are written.
const QUIET: Duration = Duration::from_secs(2);
/// The time from one write to the next. A write makes whole files new, so the time grows.
const PAUSES: [u64; 5] = [0, 10, 30, 60, 120];
/// With fewer bytes of code in memory the change to files is not worth the time of the next translations.
const WORTH: usize = 1 << 20;
/// How often to look for a moment in which no thread runs code, after the files are written.
const LOOKS: u32 = 25;
const LOOK: Duration = Duration::from_millis(200);
/// Parts of a library that must be the same as before, besides the size and the time of its file.
const SAMPLES: u64 = 8;
const SAMPLE: usize = 4096;

pub struct Keeper {
    folder: PathBuf,
    /// This program: another build may translate in another way.
    program: Vec<u8>,
}

impl Keeper {
    /// `None` when this program cannot be told from another build of it.
    pub fn new(folder: &Path) -> Option<Keeper> {
        let file = std::env::current_exe().and_then(std::fs::metadata).ok()?;
        let time = file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let mut program = env!("CARGO_PKG_VERSION").as_bytes().to_vec();
        program.extend(file.len().to_le_bytes());
        program.extend(time.as_nanos().to_le_bytes());
        Some(Keeper { folder: folder.to_owned(), program })
    }

    /// Takes the translations of a library that the guest has loaded. `offset` is that of its code in the file.
    pub fn open(&self, engine: &Shared, file: &Stat, offset: u64, range: Range<u64>, is_c_library: bool) {
        let mut key = Sha256::new();
        key.update((self.program.len() as u64).to_le_bytes());
        key.update(&self.program);
        key.update(engine.features().to_le_bytes());
        let len = range.end - range.start;
        for n in [file.size as u64, file.mtime.sec as u64, file.mtime.nsec as u64, offset, len] {
            key.update(n.to_le_bytes());
        }
        key.update([is_c_library as u8]);
        for k in 0..SAMPLES {
            let inside = len.saturating_sub(SAMPLE as u64) * k / (SAMPLES - 1);
            let at = range.start + inside / 4096 * 4096;
            // A file that ends before its mapping has nothing there. Its size is a part of the key.
            let bytes = user::read_bytes(at, SAMPLE.min(len as usize)).unwrap_or_default();
            key.update(bytes);
        }
        engine.open_library(range, &self.folder, key.finalize().into());
    }
}

/// Starts the thread that writes the files.
pub fn start(process: &Arc<Process>) {
    let weak = Arc::downgrade(process);
    let thread = std::thread::Builder::new().name("translations".into()).spawn(move || write_all(&weak));
    match thread {
        Ok(thread) => process.code.engine.set_writer(thread.thread().clone()),
        Err(e) => process.note_missing(format!("a thread that keeps translations ({e})")),
    }
}

/// Writes the files. False when that is not possible. Then the next session translates again.
pub fn save(process: &Process) -> bool {
    let result = process.code.engine.save();
    if let Err(e) = &result {
        process.note_missing(format!("a place for translations of libraries ({e})"));
    }
    result.is_ok()
}

fn write_all(process: &Weak<Process>) {
    for pause in PAUSES.into_iter().chain(std::iter::repeat(PAUSES[PAUSES.len() - 1])) {
        pause_for(process, Duration::from_secs(pause));
        let mut last = 0;
        loop {
            let Some(p) = process.upgrade() else { return };
            let fresh = p.code.engine.fresh();
            // A few new ones do not count, because an app that moves something always makes some.
            if fresh != 0 && fresh.saturating_sub(last) <= fresh / 16 {
                if !save(&p) {
                    return;
                }
                drop(p);
                move_to_files(process);
                break;
            }
            last = fresh;
            drop(p);
            // Somebody wakes this thread when there is a first translation, or when the process is gone.
            if fresh == 0 { std::thread::park() } else { pause_for(process, QUIET) }
        }
    }
}

/// The files have everything now, and the memory with the same is free as soon as the app stands still.
fn move_to_files(process: &Weak<Process>) {
    for _ in 0..LOOKS {
        let Some(p) = process.upgrade() else { return };
        if p.code.engine.move_to_files(WORTH) {
            bareapk_mem::empty_thread_cache();
            return;
        }
        drop(p);
        pause_for(process, LOOK);
    }
}

/// Waits for a time, or until the process is gone.
fn pause_for(process: &Weak<Process>, time: Duration) {
    let end = Instant::now() + time;
    while process.strong_count() > 0 {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::park_timeout(left);
    }
}
