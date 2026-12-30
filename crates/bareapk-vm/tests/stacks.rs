//! What a report about an app that does not answer says.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bareapk_vm::{Options, Vm};

mod common;
use common::{Printed, registry, session};

#[test]
fn stacks_show_where_the_main_thread_waits() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let os = session(&image, &std::env::temp_dir(), &Printed::default()).unwrap();
    let env = Vm::start(Options::new(&image, os), registry()).unwrap_or_else(|e| panic!("{e}"));
    let vm = env.vm().clone();
    let reader = std::thread::spawn(move || {
        let begin = Instant::now();
        loop {
            let stacks = vm.stacks().expect("all threads stop");
            let main = &stacks[0];
            if main.lines.iter().any(|line| line.starts_with("java.lang.Thread.sleep(")) {
                return (main.name.clone(), main.lines.clone());
            }
            assert!(begin.elapsed() < Duration::from_secs(8), "{stacks:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    env.call_static::<()>("java/lang/Thread", "sleep", "(J)V", (1000i64,)).unwrap();
    let (name, lines) = reader.join().unwrap();
    assert_eq!(name, "main");
    assert!(lines[0].ends_with("(Native Method)"), "{lines:?}");
}
