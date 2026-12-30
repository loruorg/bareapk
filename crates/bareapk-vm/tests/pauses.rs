//! Holds the time that collections stop a program with a large heap.
//!
//! `BAREAPK_IMAGE` names the platform image.

use std::path::PathBuf;

use bareapk_vm::{Env, Options, Ref, Vm};

mod common;
use common::{Printed, registry, session};

/// Objects in each group, and bytes of each object without its head.
const GROUP: usize = 1000;
const BYTES: usize = 84;
const GROUPS: usize = 2000;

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
    let os = session(&image, &std::env::temp_dir(), &Printed::default()).unwrap();
    let env = Vm::start(Options::new(&image, os), registry()).unwrap_or_else(|e| panic!("{e}"));
    let object = env.find_class("java/lang/Object").unwrap();
    let all = env.global(env.new_object_array(object, GROUPS).unwrap());
    let put = |i: usize| {
        let new = group(&env);
        env.elements::<Ref>(all.get(&env)).unwrap().set(i, new);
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
    let (count, time) = (end.count - built.count, end.paused_us - built.paused_us);
    let average = time / count.max(1);
    let live = end.live >> 20;
    eprintln!("{live} MB, {count} pauses, {average} us on average, {} us at most", end.longest_us);
    assert!((180..260).contains(&live), "{live} MB are alive");
    assert!(end.full >= 4);
    // On an idle computer a pause takes less than 5 ms, also the longest one. A busy one can take the processor away.
    assert!(average < 5_000, "{average} us");
    assert!(end.longest_us < 100_000, "{} us", end.longest_us);
    let first = env.elements::<Ref>(all.get(&env)).unwrap().get(0);
    assert_eq!(env.elements::<Ref>(first).unwrap().iter().filter(|r| r.is_null()).count(), 0);
}
