//! Java code and a guest library that call each other. `cargo xtask native-fixtures` builds both.

#[path = "common/session.rs"]
mod session;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bareapk_native::{Jni, Start};
use bareapk_vm::{Env, Options, Ref, Registry, Thrown, Vm};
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

fn fixtures() -> Option<PathBuf> {
    let folder = std::env::var_os("BAREAPK_FIXTURES").map(PathBuf::from).unwrap_or_else(|| {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
        target.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).join("fixtures")
    });
    let jni = folder.join("jni");
    if !jni.join("programs.dex").exists() {
        eprintln!("SKIPPED: run `cargo xtask native-fixtures jni` to build the programs of this test");
        return None;
    }
    Some(jni)
}

fn call_main(env: &Env, arguments: &[&str]) -> Result<(), Thrown> {
    let loader = env.new_object(
        "dalvik/system/PathClassLoader",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/ClassLoader;)V",
        (env.new_string(&format!("{APP}/programs.dex"))?, env.new_string(APP)?, Ref::NULL),
    )?;
    let class = env.find_class_in(loader, "Jni")?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    env.invoke(main, Ref::NULL, (env.new_string_array(arguments)?,))
}

/// Runs the Java program and returns what it prints.
fn run(arguments: &[&str], checked: bool) -> Option<String> {
    let files = fixtures()?;
    let file = |name: &str| (name.to_owned(), files.join(name));
    let s = session::start(vec![file("programs.dex"), file("libjnifixture.so")], &Start::default())?;
    let out = Printed::default();
    let fd = s.os.open_stream(None, Some(Box::new(out.clone())), "output").unwrap();
    for standard in [1, 2] {
        s.os.dup2(fd, standard, false).unwrap();
    }
    // A crash after the end of the program counts too, for example when the threads end.
    s.os.set_crash_log(Box::new(|signal, report| {
        eprintln!("signal {signal}\n{report}");
        std::process::abort();
    }));
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    let mut options = Options::new(session::image()?, s.os.clone());
    options.heap_max = 128 << 20;
    let env = Vm::start(options, registry).unwrap_or_else(|e| panic!("{e}"));
    let jni = Jni::new(env.vm(), s.process.clone(), s.main).unwrap();
    jni.check_calls(checked);
    assert!(env.vm().set_native_linker(jni));
    let result = call_main(&env, arguments);
    let mut text = String::from_utf8_lossy(&out.0.lock().unwrap()).into_owned();
    if let Err(t) = result {
        text += &format!("uncaught {}", env.describe(env.catch(t)));
    }
    let mut missing = [env.vm().missing(), s.process.missing()].concat();
    // The program calls it once before the library has registered it.
    missing.retain(|(name, _)| name != "Jni.registered(I)I");
    assert!(missing.is_empty(), "{text}\nmissing: {missing:?}");
    Some(text)
}

fn compare(checked: bool) {
    let Some(text) = run(&[], checked) else { return };
    let expected = include_str!("../../../tests/fixtures/jni/Jni.expected").replace("\r\n", "\n");
    for (i, (got, want)) in text.lines().zip(expected.lines()).enumerate() {
        assert_eq!(got, want, "line {}\n{text}", i + 1);
    }
    assert_eq!(text.lines().count(), expected.lines().count(), "{text}");
}

#[test]
fn java_and_guest_code_call_each_other() {
    compare(false);
}

#[test]
fn a_correct_library_passes_all_checks() {
    compare(true);
}

/// The cost of calls: `cargo test --release -p bareapk-native --test jni speed -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn speed() {
    if let Some(text) = run(&["1000000"], false) {
        text.lines().filter(|l| l.contains(" ns")).for_each(|l| println!("{l}"));
    }
}
