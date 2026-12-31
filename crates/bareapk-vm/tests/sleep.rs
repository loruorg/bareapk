//! Which threads end the sleep of a runtime.

use std::sync::mpsc::channel;
use std::thread::spawn;
use std::time::{Duration, Instant};

use bareapk_vm::{Options, Registry, Vm};

const PAUSE: Duration = Duration::from_millis(50);
const PATIENCE: Duration = Duration::from_secs(20);

#[test]
fn a_watcher_waits_for_another_thread() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    if !Vm::CAN_SLEEP {
        eprintln!("skipped: no runtime sleeps on this system");
        return;
    }
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let os = bareapk_vm::plain_os(&image, vec![]).unwrap();
    let env = Vm::start(Options::new(image, os), registry).unwrap_or_else(|e| panic!("{e}"));
    let vm = env.vm().clone();
    // A runtime sleeps only if that saves enough memory, and a small one saves too little.
    let Ok(array) = env.new_array_from(&vec![7i32; 1 << 18]) else { panic!("no memory for an array") };
    let _array = env.global(array);
    for (name, wakes) in [("FinalizerWatchdogDaemon", false), ("worker", true)] {
        let (go, wait) = channel::<()>();
        let (ready, is_ready) = channel::<()>();
        let own = vm.clone();
        let thread = spawn(move || {
            let env = own.attach(name, true).unwrap();
            env.blocking(|| {
                ready.send(()).unwrap();
                wait.recv().unwrap();
            });
        });
        // A runtime with little to pack stays awake.
        env.new_array_from(&(0..200_000).collect::<Vec<i32>>()).unwrap();
        env.blocking(|| {
            is_ready.recv().unwrap();
            // The daemons of Java have work after the start, and a busy computer can keep a thread from stopping in time.
            let start = Instant::now();
            while vm.sleep(|| {}).is_none() || {
                std::thread::sleep(PAUSE);
                !vm.is_packed()
            } {
                assert!(start.elapsed() < 3 * PATIENCE, "{name}: it does not fall asleep");
                std::thread::sleep(PAUSE);
            }
            go.send(()).unwrap();
            let end = Instant::now() + if wakes { PATIENCE } else { PAUSE };
            while vm.is_packed() && Instant::now() < end {
                std::thread::sleep(PAUSE / 10);
            }
            assert_eq!(vm.is_packed(), !wakes, "{name}");
        });
        // This thread has gone on, and so can the other.
        assert!(!vm.is_packed());
        env.blocking(|| thread.join().unwrap());
    }
}
