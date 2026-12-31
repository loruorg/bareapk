//! What a second process of an app costs before its first own code: a runtime with the same start image in this host process, on
//! a kernel that comes from that of the first one.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::SessionOptions;
use bareapk_os::Child;
use bareapk_vm::{Options, Vm};

use super::{Addresses, STEPS, images, make_start_image, maker_options};
use crate::{compiler, launch};

const PATIENCE: Duration = Duration::from_secs(10);
/// Bytes that a second runtime may keep for itself while it has nothing to do.
const MOST_AT_REST: usize = 5 << 20;

/// Bytes that no other process has, also those that the system has put into its swap file.
fn own_memory() -> usize {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let field = |name| {
        let line = text.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next()?.parse::<usize>().ok()
    };
    (field("Private_Dirty:").unwrap() + field("Swap:").unwrap_or(0)) << 10
}

fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(start.elapsed() < PATIENCE, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_second_runtime_is_small() {
    let Some(platform) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    if !Vm::CAN_SLEEP {
        eprintln!("skipped: no runtime sleeps on this system");
        return;
    }
    make_start_image(&platform, None, Addresses::Bits64).unwrap();
    let session = SessionOptions::new(&platform, "", "");
    let mut options = maker_options(&session, Addresses::Bits64).unwrap();
    options.start_images = Some(images(&platform));
    let os = options.os.clone();
    let start = |options: Options| {
        let mut times = vec![("start", Instant::now())];
        let natives = launch::registry().into();
        times.push(("natives", Instant::now()));
        let env = Vm::start_ready(options, natives, None).unwrap_or_else(|e| panic!("{e}"));
        assert!(env.vm().has_start_image());
        times.push(("runtime", Instant::now()));
        let keeper = compiler::install(env.vm(), compiler::Options::default());
        times.push(("compiler", Instant::now()));
        let done = env.round(|| env.run_steps(STEPS));
        done.unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))));
        times.push(("steps", Instant::now()));
        let parts: Vec<String> =
            times.windows(2).map(|two| format!("{} {:?}", two[1].0, two[1].1 - two[0].1)).collect();
        (env, keeper, format!("{:?} ({})", times[times.len() - 1].1 - times[0].1, parts.join(", ")))
    };
    let (first, _keeper, time) = start(options.clone());
    eprintln!("the first one: {time}, {} KB in this process", own_memory() >> 10);

    // The later ones find the files in the memory of the computer and their code in its caches, as in an app that runs.
    for round in 0..3 {
        let child = Child {
            command_line: vec!["com.bareapk.test:other".into()],
            environment: os.environment().to_vec(),
            folder: "/".into(),
            files: vec![0, 1, 2],
            ..Child::default()
        };
        let (kernel, tell_end) = os.child(child).unwrap();
        let options = Options { os: kernel.clone(), ..options.clone() };
        let before = own_memory();
        let grown = || own_memory().saturating_sub(before);
        let work = || {
            kernel.become_main_thread();
            let (env, keeper, time) = start(options);
            let at_main = grown();
            env.collect_garbage();
            let vm = env.vm().clone();
            env.blocking(|| {
                wait_until("the runtime does not fall asleep", || vm.sleep(|| ()).is_some());
                let at_rest = grown();
                eprintln!("round {round}: {time}, {} KB, at rest {} KB", at_main >> 10, at_rest >> 10);
                assert!(at_rest < MOST_AT_REST, "{at_rest} bytes");
            });
            drop((env, keeper));
            vm.end_threads().unwrap();
            let left = Arc::downgrade(&vm);
            drop(vm);
            wait_until("a thread still has the runtime", || left.strong_count() == 0);
            // SAFETY: the runtime is gone with all its threads, and no other code has memory of this process.
            unsafe { kernel.release() };
            tell_end.tell(0);
        };
        std::thread::scope(|s| {
            let thread = std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, work).unwrap();
            first.blocking(|| thread.join().unwrap());
        });
        eprintln!("round {round}: {} KB stay after its end", grown() >> 10);
    }
}
