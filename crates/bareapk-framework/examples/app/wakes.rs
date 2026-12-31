//! Counts how often the threads of the session wake up while nothing happens.

use std::collections::BTreeMap;
use std::time::Duration;

/// Name, and how often it gave its processor away, for each thread. The numbers are those of the Linux kernel.
fn threads() -> BTreeMap<String, (String, u64)> {
    let mut out = BTreeMap::new();
    for folder in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let status = std::fs::read_to_string(folder.path().join("status")).unwrap_or_default();
        let value = |name: &str| {
            let line = status.lines().find_map(|line| line.strip_prefix(name));
            line.unwrap_or_default().trim().to_owned()
        };
        let count = |name: &str| value(name).parse::<u64>().unwrap_or(0);
        let switches = count("voluntary_ctxt_switches:") + count("nonvoluntary_ctxt_switches:");
        out.insert(folder.file_name().to_string_lossy().into_owned(), (value("Name:"), switches));
    }
    out
}

pub fn print(time: Duration) {
    let before = threads();
    if before.is_empty() {
        println!("this system does not count what threads do");
        return;
    }
    std::thread::sleep(time);
    let mut all = 0;
    for (id, (name, count)) in threads() {
        let new = count - before.get(&id).map_or(0, |(_, count)| *count);
        // The thread that counts is awake for this function.
        if new > 0 && id != std::process::id().to_string() {
            println!("{new:>6} {name}");
            all += new;
        }
    }
    println!("{:.2} wake-ups in a second, {} threads", all as f64 / time.as_secs_f64(), before.len());
}
