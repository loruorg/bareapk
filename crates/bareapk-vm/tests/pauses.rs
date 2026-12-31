//! Holds the time that collections stop a program with a large heap.
//!
//! `BAREAPK_IMAGE` names the platform image.

use std::path::{Path, PathBuf};

use bareapk_vm::{Env, Options, Ref, Vm};

mod common;
use common::{Printed, registry, session};

/// Objects in each group, and bytes of each object without its head.
const GROUP: usize = 1000;
const BYTES: usize = 84;
const GROUPS: usize = 2000;
/// Windows counts the processor time of a thread in steps of this many microseconds, and a short pause can take a whole one.
const STEP: u64 = if cfg!(windows) { 15_625 } else { 0 };

fn group(env: &Env) -> Ref {
    let object = env.find_class("java/lang/Object").unwrap();
    let group = env.new_object_array(object, GROUP).unwrap();
    for i in 0..GROUP {
        let bytes = env.new_array::<i8>(BYTES).unwrap();
        env.elements::<Ref>(group).unwrap().set(i, bytes);
    }
    group
}

#[test]
fn a_large_heap_has_short_pauses() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    // The limits hold on a computer with nothing else to do. With much other work even the processor time of the collector can
    // be some times as long, but not in each of these runs.
    let mut run = measure(&image);
    for _ in 0..3 {
        if run.is_ok() {
            break;
        }
        run = measure(&image);
    }
    run.unwrap();
}

/// Fails with a text when a pause was too long.
fn measure(image: &Path) -> Result<(), String> {
    let os = session(image, &std::env::temp_dir(), &Printed::default()).unwrap();
    let env = Vm::start(Options::new(image, os), registry()).unwrap_or_else(|e| panic!("{e}"));
    let object = env.find_class("java/lang/Object").unwrap();
    let all = env.global(env.new_object_array(object, GROUPS).unwrap());
    let put = |i: usize| {
        env.round(|| {
            let new = group(&env);
            env.elements::<Ref>(all.get(&env)).unwrap().set(i, new);
        });
    };
    (0..GROUPS).for_each(put);
    let built = env.vm().gc_stats();
    // Some of the old objects die, new ones come, and a complete collection goes on meanwhile.
    std::thread::scope(|s| {
        let vm = env.vm().clone();
        let full = s.spawn(move || {
            let env = vm.attach("collector", true).unwrap();
            (0..4).for_each(|_| env.collect_garbage());
        });
        for i in (0..GROUPS).step_by(7) {
            put(i);
        }
        env.blocking(|| full.join().unwrap());
    });
    let end = env.vm().gc_stats();
    let count = (end.count - built.count).max(1);
    let (average, work) = ((end.paused_us - built.paused_us) / count, (end.work_us - built.work_us) / count);
    let live = end.live >> 20;
    eprintln!(
        "{live} MB, {count} pauses, {average} us on average, {} us at most, work {work} us on average, {} us at most",
        end.longest_us, end.most_work_us
    );
    assert!((180..260).contains(&live), "{live} MB are alive");
    assert!(end.full >= 4);
    // Far more than a busy computer needs, but a thread that does not stop for the collector takes longer.
    assert!(average < 200_000, "{average} us");
    let first = env.elements::<Ref>(all.get(&env)).unwrap().get(0);
    assert_eq!(env.elements::<Ref>(first).unwrap().iter().filter(|r| r.is_null()).count(), 0);
    // Other programs can take the processor away in a pause, so the limits are for what the collector does in it.
    if work >= 3_000 {
        return Err(format!("{work} us of work in a pause"));
    }
    if end.most_work_us >= 10_000 + STEP {
        return Err(format!("{} us of work in the longest pause", end.most_work_us));
    }
    Ok(())
}
