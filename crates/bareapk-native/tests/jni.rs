//! Java code and a guest library that call each other. `cargo xtask native-fixtures` builds both.

#[path = "common/session.rs"]
mod session;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bareapk_native::{Abi, Jni, Setup, Start, user};
use bareapk_vm::{Attached, Env, Options, Ref, Registry, Thrown, Vm};
use session::APP;

#[derive(Clone, Default)]
struct Printed(Arc<Mutex<Vec<u8>>>);

impl Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn fixtures(abi: Abi) -> Option<PathBuf> {
    let folder = std::env::var_os("BAREAPK_FIXTURES").map(PathBuf::from).unwrap_or_else(|| {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
        target.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).join("fixtures")
    });
    let jni = if abi == Abi::Arm64 { "jni".to_owned() } else { format!("jni-{}", abi.name()) };
    let jni = folder.join(jni);
    if !jni.join("programs.dex").exists() {
        eprintln!("SKIPPED: run `cargo xtask native-fixtures jni` to build the programs of this test");
        return None;
    }
    Some(jni)
}

fn new_loader(env: &Env) -> Result<Ref, Thrown> {
    env.new_object(
        "dalvik/system/PathClassLoader",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/ClassLoader;)V",
        (env.new_string(&format!("{APP}/programs.dex"))?, env.new_string(APP)?, Ref::NULL),
    )
}

fn call_main(env: &Env, arguments: &[&str]) -> Result<(), Thrown> {
    let loader = new_loader(env)?;
    let class = env.find_class_in(loader, "Jni")?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    env.invoke(main, Ref::NULL, (env.new_string_array(arguments)?,))
}

struct Started {
    env: Attached,
    jni: Arc<Jni>,
    out: Printed,
    _folder: session::Folder,
}

/// A runtime with the program and its library, before the first class of the program.
fn start(abi: Abi, checked: bool) -> Option<Started> {
    let files = fixtures(abi)?;
    let file = |name: &str| (name.to_owned(), files.join(name));
    let (os, folder) = session::kernel_for(abi, vec![file("programs.dex"), file("libjnifixture.so")])?;
    let out = Printed::default();
    let fd = os.open_stream(None, Some(Box::new(out.clone())), "output").unwrap();
    for standard in [1, 2] {
        os.dup2(fd, standard, false).unwrap();
    }
    // A crash after the end of the program counts too, for example when the threads end.
    os.set_crash_log(Box::new(|signal, report| {
        eprintln!("signal {signal}\n{report}");
        std::process::abort();
    }));
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    let mut options = Options::new(session::image()?, os.clone());
    options.heap_max = 128 << 20;
    let setup = Setup { start: Start { abi, ..Start::default() }, ..Setup::default() };
    let env = Vm::start(options, registry).unwrap_or_else(|e| panic!("{e}"));
    let jni = Arc::new(Jni::new(env.vm(), setup));
    jni.check_calls(checked);
    assert!(env.vm().set_native_linker(jni.clone()));
    Some(Started { env, jni, out, _folder: folder })
}

/// Runs the Java program and returns what it prints.
fn run(abi: Abi, arguments: &[&str], checked: bool) -> Option<String> {
    let Started { env, jni, out, _folder } = start(abi, checked)?;
    let result = call_main(&env, arguments);
    let mut text = String::from_utf8_lossy(&out.0.lock().unwrap()).into_owned();
    if let Err(t) = result {
        text += &format!("uncaught {}", env.describe(env.catch(t)));
    }
    let mut missing = [env.vm().missing(), jni.process().unwrap().missing()].concat();
    // The program calls it once before the library has registered it.
    missing.retain(|(name, _)| name != "Jni.registered(I)I");
    assert!(missing.is_empty(), "{text}\nmissing: {missing:?}");
    Some(text)
}

fn compare(abi: Abi, checked: bool) {
    let Some(text) = run(abi, &[], checked) else { return };
    let expected = include_str!("../../../tests/fixtures/jni/Jni.expected").replace("\r\n", "\n");
    for (i, (got, want)) in text.lines().zip(expected.lines()).enumerate() {
        assert_eq!(got, want, "line {}\n{text}", i + 1);
    }
    assert_eq!(text.lines().count(), expected.lines().count(), "{text}");
}

#[test]
fn java_and_guest_code_call_each_other() {
    compare(Abi::Arm64, false);
}

#[test]
fn java_and_x86_64_code_call_each_other() {
    compare(Abi::X86_64, false);
    compare(Abi::X86_64, true);
}

#[test]
fn java_and_arm32_code_call_each_other() {
    // Once, because only one runtime at a time can have 32-bit code, and the threads of the first one end late.
    compare(Abi::Arm32, true);
}

#[test]
fn a_correct_library_passes_all_checks() {
    compare(Abi::Arm64, true);
}

#[test]
fn variables_of_java_code_reach_the_c_library() {
    let Some(Started { env, jni, .. }) = start(Abi::Arm64, false) else { return };
    let set = |name: &str, value: &str, over: bool| {
        let (name, value) = (env.new_string(name)?, env.new_string(value)?);
        let descriptor = "(Ljava/lang/String;Ljava/lang/String;Z)V";
        env.call_static::<()>("android/system/Os", "setenv", descriptor, (name, value, over))
    };
    let run = || -> Result<(), Thrown> {
        set("EARLY", "before the library", true)?;
        let loader = new_loader(&env)?;
        let library = format!("{APP}/libjnifixture.so");
        let getenv = jni.symbol(&env, &library, loader, "getenv").expect("the C library has it");
        let get = |name: &str| -> Result<Option<String>, Thrown> {
            let name = jni.process().unwrap().lend_text(name).unwrap();
            let at = jni.call(&env, getenv, |_| vec![name.address()])?;
            Ok((at != 0).then(|| String::from_utf8(user::text(at).unwrap()).unwrap()))
        };
        assert_eq!(get("EARLY")?.as_deref(), Some("before the library"));
        assert_eq!(get("ANDROID_ROOT")?.as_deref(), Some("/system"));
        set("LATE", "after the library", false)?;
        assert_eq!(get("LATE")?.as_deref(), Some("after the library"));
        set("LATE", "not again", false)?;
        assert_eq!(get("LATE")?.as_deref(), Some("after the library"));
        set("LATE", "once more", true)?;
        assert_eq!(get("LATE")?.as_deref(), Some("once more"));
        let name = env.new_string("LATE")?;
        env.call_static::<()>("android/system/Os", "unsetenv", "(Ljava/lang/String;)V", (name,))?;
        assert_eq!(get("LATE")?, None);
        Ok(())
    };
    run().unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
}

/// Threads of a pool end long after their last call. Their guest stacks are packed by then, and the C library still runs on them.
#[test]
fn a_thread_ends_after_a_long_rest() {
    for abi in [Abi::X86_64, Abi::Arm64] {
        let Some(Started { env, jni, .. }) = start(abi, false) else { return };
        let library = format!("{APP}/libjnifixture.so");
        let loader = new_loader(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        let getenv = jni.symbol(&env, &library, loader, "getenv").expect("the C library has it");
        let (vm, own) = (env.vm().clone(), jni.clone());
        let (called, wait_for_call) = std::sync::mpsc::channel();
        let (end, wait_for_end) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let env = vm.attach("pool", true).unwrap();
            let name = own.process().unwrap().lend_text("ANDROID_ROOT").unwrap();
            let at = own.call(&env, getenv, |_| vec![name.address()]);
            called.send(at.is_ok_and(|at| at != 0)).unwrap();
            // The thread waits for work that never comes.
            let _ = wait_for_end.recv();
        });
        assert!(wait_for_call.recv().unwrap());
        let packed = env.blocking(|| env.vm().os().memory().pack());
        assert!(packed.is_some() || !cfg!(target_os = "linux"));
        drop(end);
        env.blocking(|| thread.join()).unwrap();
    }
}

/// The first thing that some threads do is a call into the app. When they end, its destructors for data of a thread need the kernel.
#[test]
fn a_thread_ends_whose_first_step_was_a_call() {
    for abi in [Abi::X86_64, Abi::Arm64] {
        let Some(Started { env, jni, .. }) = start(abi, false) else { return };
        let library = format!("{APP}/libjnifixture.so");
        let loader = new_loader(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        let find = |name: &str| jni.symbol(&env, &library, loader, name).expect("the fixture has it");
        let (keep, ends) = (find("keep_until_the_end"), find("count_ends"));
        let (vm, own) = (env.vm().clone(), jni.clone());
        let thread = std::thread::spawn(move || {
            let env = vm.attach("bridge", true).unwrap();
            own.call(&env, keep, |_| Vec::<u64>::new()).is_ok()
        });
        assert!(env.blocking(|| thread.join()).unwrap());
        assert!(jni.call(&env, ends, |_| Vec::<u64>::new()).is_ok_and(|n| n as u32 == 1));
    }
}

/// The cost of calls: `cargo test --release -p bareapk-native --test jni speed -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn speed() {
    for abi in Abi::ALL {
        if let Some(text) = run(abi, &["1000000"], false) {
            println!("{}", abi.name());
            text.lines().filter(|l| l.contains(" ns")).for_each(|l| println!("{l}"));
        }
    }
}
