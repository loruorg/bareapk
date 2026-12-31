//! A process ends while its threads use the heap. Windows stops them wherever they are, also when they hold a lock.

use std::cell::RefCell;
use std::hint::black_box;
use std::process::{Child, Command, ExitStatus, Stdio, exit};
use std::time::{Duration, Instant};

#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

/// More than a thread keeps, so that it has to go to the common heap, and something with pages of its own.
fn many() -> Vec<Vec<u8>> {
    (0..500).map(|i| vec![i as u8; if i % 100 == 0 { 100_000 } else { 64 }]).collect()
}

/// Uses the heap once more when its thread ends.
struct Last(Vec<Vec<u8>>);

impl Drop for Last {
    fn drop(&mut self) {
        let mut new = many();
        assert_eq!(new, self.0);
        for bytes in &mut new {
            bytes.resize(bytes.len() * 3, 1);
            bytes.shrink_to(1);
        }
        assert!(new.iter().zip(&self.0).all(|(new, old)| new.starts_with(old)));
    }
}

#[test]
#[ignore = "the process of the test below"]
fn busy() {
    thread_local! {
        static LAST: RefCell<Option<Last>> = const { RefCell::new(None) };
    }
    LAST.set(Some(Last(many())));
    for _ in 0..4 {
        std::thread::spawn(|| {
            loop {
                black_box(many());
            }
        });
    }
    std::thread::sleep(Duration::from_millis(5));
    // This thread keeps some free objects, which it gives back at its end.
    drop(black_box(many()));
    exit(7);
}

fn end_of(child: &mut Child) -> Option<ExitStatus> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    None
}

#[test]
fn a_busy_process_ends() {
    for run in 0..20 {
        let mut test = Command::new(std::env::current_exe().unwrap());
        test.args(["--exact", "busy", "--ignored", "--nocapture"]).stdout(Stdio::null());
        let status = end_of(&mut test.spawn().unwrap());
        let status = status.unwrap_or_else(|| panic!("run {run} still waits for a lock at its end"));
        assert_eq!(status.code(), Some(7), "run {run}");
    }
}
