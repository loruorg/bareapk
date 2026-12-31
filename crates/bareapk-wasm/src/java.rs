//! Runs the main method of a Java class with the platform, but without an app. For tests and measurements.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bareapk_os::{HostFolder, Mount};
use bareapk_vm::{Env, Options, Ref, Registry, Thrown, Vm};

/// Where the program sees the folder with its code.
const FOLDER: &str = "/data/app/test";
const CODE: &str = "/data/app/test/programs.dex";

/// `programs` is a folder with the file `programs.dex`. The times go to the error output. With `is_harried`, a thread collects
/// garbage all the time, and each collection looks for lost objects.
pub fn run(
    image: &Path,
    programs: &Path,
    class: &str,
    arguments: &[&str],
    is_harried: bool,
) -> Result<(), String> {
    let start = Instant::now();
    let programs = vec![Mount::host(FOLDER, HostFolder::read_only(programs))];
    let os = bareapk_vm::plain_os(image, programs).map_err(|e| e.message().to_string())?;
    let mut options = Options::new(image, os);
    options.class_path = CODE.into();
    options.properties = vec![("java.io.tmpdir".into(), "/tmp".into())];
    let env = Vm::start(options, registry()).map_err(|e| e.to_string())?;
    let started = start.elapsed();
    let harrier = is_harried.then(|| harry(env.vm()));
    let result = call_main(&env, class, arguments);
    let text = result.map_err(|thrown| format!("uncaught {}", env.describe(env.catch(thrown))));
    env.vm().wait_for_threads(&env);
    if let Some((is_done, thread)) = harrier {
        is_done.store(true, Relaxed);
        env.blocking(|| thread.join()).map_err(|_| "the collector has failed")?;
        eprintln!("runtime 0 ms, {:?}", env.vm().gc_stats());
    }
    eprintln!("runtime {} ms, {class} {} ms", started.as_millis(), (start.elapsed() - started).as_millis());
    for (name, count) in env.vm().missing() {
        eprintln!("missing: {name}, {count} calls");
    }
    text
}

/// Collects garbage until the flag is set. The program gets at least half of the time.
fn harry(vm: &Arc<Vm>) -> (Arc<AtomicBool>, JoinHandle<()>) {
    vm.check_collections();
    let is_done = Arc::new(AtomicBool::new(false));
    let (vm, done) = (vm.clone(), is_done.clone());
    let work = move || {
        let mut last = Duration::ZERO;
        for round in 0.. {
            if done.load(Relaxed) {
                break;
            }
            std::thread::sleep(last.max(Duration::from_millis(3)));
            let start = Instant::now();
            let env = vm.attach("harrier", true).expect("a thread more has a place");
            if round % 4 == 0 {
                env.collect_garbage()
            } else {
                env.collect_new_garbage()
            }
            drop(env);
            last = start.elapsed();
        }
    };
    (is_done, std::thread::spawn(work))
}

fn call_main(env: &Env, class: &str, arguments: &[&str]) -> Result<(), Thrown> {
    let boot = "()Ljava/lang/BootClassLoader;";
    let boot: Ref = env.call_static("java/lang/BootClassLoader", "getInstance", boot, ())?;
    let types = "(Ljava/lang/String;Ljava/lang/ClassLoader;)V";
    let loader = env.new_object("dalvik/system/PathClassLoader", types, (env.new_string(CODE)?, boot))?;
    let thread: Ref = env.call_static("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
    env.call::<()>(thread, "setContextClassLoader", "(Ljava/lang/ClassLoader;)V", (loader,))?;
    let class = env.find_class_in(loader, class)?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    env.invoke(main, Ref::NULL, (env.new_string_array(arguments)?,))
}

/// The natives of the runtime, and the few of the framework that the core libraries use.
fn registry() -> Registry {
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let nanos = |env: &Env| env.vm().os().monotonic_nanos();
    registry.class("android/os/SystemClock").method("elapsedRealtimeNanos", "()J", nanos);
    let no_statistics = |_: &Env, _: Ref, _: i32, _: i32| {};
    registry.class("android/util/StatsLog").method("writeImpl", "([BII)V", no_statistics);
    registry
}
