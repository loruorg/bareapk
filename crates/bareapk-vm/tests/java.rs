//! Runs the programs of `tests/fixtures/java` and compares what they print with the JVM: by the interpreter alone, with the
//! compiler as in normal use, with all methods or half of them compiled before their first call, and with code for a part
//! of the platform that was made ahead of time.
//!
//! `cargo xtask java-fixtures` makes the files. `BAREAPK_IMAGE` names the platform image, and `BAREAPK_PROGRAMS=Name,Other`
//! picks programs.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_jit::Options as Jit;
use bareapk_os::{HostFolder, Mount, Os, OsConfig};
use bareapk_vm::{Env, Options, Ref, Registry, Thrown, Vm};

/// Collects what a program prints.
#[derive(Clone, Default)]
struct Printed(Arc<Mutex<Vec<u8>>>);

impl Printed {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn session(image: &Path, programs: &Path, out: &Printed) -> Result<Arc<Os>, bareapk_os::Errno> {
    let mut config = OsConfig::default();
    for (at, path) in [
        ("/system/etc", image.join("etc")),
        ("/system/framework", image.join("framework")),
        ("/apex/com.android.i18n/etc/icu", image.join("icu")),
        ("/apex/com.android.tzdata/etc/tz", image.join("tz/tz")),
        ("/apex/com.android.tzdata/etc/icu", image.join("tz/icu")),
        ("/data/app/test", programs.into()),
    ] {
        config.mounts.push(Mount::host(at, HostFolder::read_only(path)));
    }
    let os = Os::new(config)?;
    os.open_stream(Some(Box::new(std::io::empty())), None, "stdin")?;
    os.open_stream(None, Some(Box::new(out.clone())), "stdout")?;
    os.open_stream(None, Some(Box::new(out.clone())), "stderr")?;
    Ok(os)
}

/// Who runs the code.
#[derive(Default)]
struct Mode {
    jit: Option<Jit>,
    /// Methods for the file with code are chosen by this number.
    ahead: Option<usize>,
}

/// Makes a file with the code of some methods of the platform, and lets the runtime use it.
fn make_ahead(env: &Env, seed: usize) -> Result<(), Box<dyn std::error::Error>> {
    const ONE_OF: usize = 2;
    static FILES: AtomicUsize = AtomicUsize::new(0);
    let all = env.vm().linked_methods();
    let some: Vec<_> = all.into_iter().skip(seed % ONE_OF).step_by(ONE_OF).collect();
    let name = format!("bareapk-ahead-{}-{}", std::process::id(), FILES.fetch_add(1, Relaxed));
    let (path, key) = (std::env::temp_dir().join(name), [seed as u8; 32]);
    bareapk_jit::ahead::prepare(env, &some);
    let made = bareapk_jit::ahead::make(env, &some, &path, &key)?;
    let mapped = env.vm().map_ahead(&path, &key, Some(made.name));
    std::fs::remove_file(&path)?;
    mapped?;
    env.vm().enter_ahead();
    assert!(made.methods > 1000 && made.refused.is_empty(), "{made:?}");
    Ok(())
}

/// Runs one program in a runtime of its own. Several run in this process at the same time.
fn run(image: &Path, programs: &Path, name: &str, mode: &Mode) -> Result<String, String> {
    let out = Printed::default();
    let os = session(image, programs, &out).map_err(|e| e.message().to_string())?;
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    // The core libraries use these parts of the framework, whose natives are in another crate.
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    registry.class("android/util/StatsLog").method(
        "writeImpl",
        "([BII)V",
        |_: &Env, _: Ref, _: i32, _: i32| {},
    );
    let mut options = Options::new(image, os);
    // Machine code can keep a dead object until its method ends. With all methods compiled, that is also true for a `main`
    // that has just used up all memory.
    let is_eager = mode.jit.as_ref().is_some_and(|j| j.wait);
    options.heap_max = if is_eager { 768 << 20 } else { 256 << 20 };
    options.class_path = "/data/app/test/programs.dex".into();
    options.properties = vec![("java.io.tmpdir".into(), "/tmp".into())];
    let env = Vm::start(options, registry).map_err(|e| e.to_string())?;
    if let Some(seed) = mode.ahead {
        make_ahead(&env, seed).map_err(|e| e.to_string())?;
    }
    if let Some(jit) = &mode.jit {
        bareapk_jit::install(env.vm(), jit.clone()).map_err(|e| e.to_string())?;
    }
    if let Err(t) = call_main(&env, name) {
        let e = env.catch(t);
        return Err(format!("{}\nuncaught {}", out.text(), env.describe(e)));
    }
    env.vm().wait_for_threads(&env);
    let missing: Vec<String> = env.vm().missing().into_iter().map(|(n, _)| n).collect();
    if missing.is_empty() {
        Ok(out.text())
    } else {
        Err(format!("{}\nmissing: {}", out.text(), missing.join("\nmissing: ")))
    }
}

fn call_main(env: &Env, name: &str) -> Result<(), Thrown> {
    let boot: Ref =
        env.call_static("java/lang/BootClassLoader", "getInstance", "()Ljava/lang/BootClassLoader;", ())?;
    let loader = env.new_object(
        "dalvik/system/PathClassLoader",
        "(Ljava/lang/String;Ljava/lang/ClassLoader;)V",
        (env.new_string("/data/app/test/programs.dex")?, boot),
    )?;
    let thread: Ref = env.call_static("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
    env.call::<()>(thread, "setContextClassLoader", "(Ljava/lang/ClassLoader;)V", (loader,))?;
    let class = env.find_class_in(loader, name)?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    env.invoke(main, Ref::NULL, (env.new_string_array::<&str>(&[])?,))
}

/// The first lines that differ.
fn difference(want: &str, got: &str) -> String {
    let mut out = String::new();
    let (mut a, mut b) = (want.lines(), got.lines());
    let (mut number, mut shown) = (0, 0);
    loop {
        number += 1;
        match (a.next(), b.next()) {
            (None, None) => return out,
            (x, y) if x == y => {}
            (x, y) => {
                shown += 1;
                if shown > 12 {
                    return out + "  ...\n";
                }
                let show = |l: Option<&str>| l.unwrap_or("(end)").chars().take(300).collect::<String>();
                out += &format!("  line {number}\n    want: {}\n    got:  {}\n", show(x), show(y));
            }
        }
    }
}

/// The start of an exception and of each of its causes, and what is missing.
fn shorten(text: &str) -> String {
    let start = text.find("\nuncaught ").or(text.find("\nmissing: ")).map_or(0, |i| i + 1);
    let mut out = String::new();
    let mut left = 0;
    for line in text[start..].lines() {
        if !line.starts_with('\t') {
            left = 9;
        }
        if left > 0 {
            out += &format!("  {line}\n");
            left -= 1;
        }
    }
    out
}

struct Outcome {
    name: String,
    time: Duration,
    problem: Option<String>,
}

fn run_all(image: &Path, folder: &Path, names: &[String], mode: &Mode) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Outcome>> = Mutex::default();
    let work = || {
        while let Some(name) = names.get(next.fetch_add(1, Relaxed)) {
            let want = std::fs::read_to_string(folder.join(format!("{name}.expected"))).unwrap();
            let start = Instant::now();
            let problem = match run(image, folder, name, mode) {
                Ok(got) if got == want => None,
                Ok(got) => Some(difference(&want, &got)),
                Err(text) => Some(shorten(&text)),
            };
            results.lock().unwrap().push(Outcome { name: name.clone(), time: start.elapsed(), problem });
        }
    };
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)).min(12);
    std::thread::scope(|s| {
        for _ in 0..threads {
            // Main threads need the stack that they have on a phone.
            std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, work).unwrap();
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by(|a, b| a.name.cmp(&b.name));
    results
}

/// The tests use all processors, so one waits for the other.
static ONE: Mutex<()> = Mutex::new(());

#[test]
fn interpreter() {
    check("interpreter", Mode::default());
}

#[test]
fn compiler() {
    check("compiler", Mode { jit: Some(Jit::default()), ..Mode::default() });
}

#[test]
fn everything_compiled() {
    check("everything compiled", Mode { jit: Some(Jit::eager()), ..Mode::default() });
}

#[test]
fn half_compiled() {
    let seed = std::process::id();
    check(&format!("half compiled, seed {seed}"), Mode { jit: Some(Jit::random(seed)), ..Mode::default() });
}

#[test]
fn made_ahead() {
    let seed = std::process::id() as usize;
    check(&format!("made ahead, seed {seed}"), Mode { jit: Some(Jit::default()), ahead: Some(seed) });
}

fn check(name: &str, mode: Mode) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let folder = target.join("fixtures/java");
    assert!(
        folder.join("programs.dex").exists(),
        "run `cargo xtask java-fixtures` first: {}",
        folder.display()
    );
    let wanted = std::env::var("BAREAPK_PROGRAMS").unwrap_or_default();
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".expected").map(String::from))
        .filter(|n| wanted.is_empty() || wanted.split(',').any(|w| w == n))
        .collect();
    names.sort();
    let mut results = run_all(&image, &folder, &names, &mode);
    let failed: Vec<String> =
        results.iter().filter(|r| r.problem.is_some()).map(|r| r.name.clone()).collect();
    for r in &results {
        if let Some(problem) = &r.problem {
            eprintln!("{}:\n{problem}", r.name);
        }
    }
    results.sort_by_key(|r| std::cmp::Reverse(r.time));
    let slow: Vec<String> =
        results.iter().take(5).map(|r| format!("{} {:.1} s", r.name, r.time.as_secs_f32())).collect();
    eprintln!("{name}: {} programs, {} failed. Slowest: {}", results.len(), failed.len(), slow.join(", "));
    assert!(failed.is_empty(), "failed: {failed:?}");
}
