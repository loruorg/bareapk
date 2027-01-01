//! A runtime with the program `Jni` and its library.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bareapk_native::{Abi, Jni, Setup, Start};
use bareapk_os::Os;
use bareapk_vm::{Attached, Env, Options, Ref, Registry, Thrown, Vm};

use crate::session::{self, APP};

#[derive(Clone, Default)]
pub struct Printed(Arc<Mutex<Vec<u8>>>);

impl Printed {
    pub fn text(&self) -> String {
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

pub fn fixtures(abi: Abi) -> Option<PathBuf> {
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

pub fn new_loader(env: &Env) -> Result<Ref, Thrown> {
    env.new_object(
        "dalvik/system/PathClassLoader",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/ClassLoader;)V",
        (env.new_string(&format!("{APP}/programs.dex"))?, env.new_string(APP)?, Ref::NULL),
    )
}

pub fn call_main(env: &Env, arguments: &[&str]) -> Result<(), Thrown> {
    let loader = new_loader(env)?;
    let class = env.find_class_in(loader, "Jni")?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    env.invoke(main, Ref::NULL, (env.new_string_array(arguments)?,))
}

pub struct Started {
    pub env: Attached,
    pub jni: Arc<Jni>,
    pub out: Printed,
    pub folder: session::Folder,
}

/// A runtime with the program and its library, before the first class of the program.
pub fn start(abi: Abi, checked: bool) -> Option<Started> {
    let files = fixtures(abi)?;
    let file = |name: &str| (name.to_owned(), files.join(name));
    let (os, folder) = session::kernel_for(abi, vec![file("programs.dex"), file("libjnifixture.so")])?;
    // A crash after the end of the program counts too, for example when the threads end.
    os.set_crash_log(Box::new(|signal, report| {
        eprintln!("signal {signal}\n{report}");
        std::process::abort();
    }));
    let (env, jni, out) = start_on(&os, abi, checked);
    Some(Started { env, jni, out, folder })
}

/// The same on a kernel that is there. The calling thread is its main thread.
pub fn start_on(os: &Arc<Os>, abi: Abi, checked: bool) -> (Attached, Arc<Jni>, Printed) {
    let out = Printed::default();
    let fd = os.open_stream(None, Some(Box::new(out.clone())), "output").unwrap();
    for standard in [1, 2] {
        os.dup2(fd, standard, false).unwrap();
    }
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    let mut options = Options::new(session::image().unwrap(), os.clone());
    options.heap_max = 128 << 20;
    let setup = Setup { start: Start { abi, ..Start::default() }, ..Setup::default() };
    let env = Vm::start(options, registry).unwrap_or_else(|e| panic!("{e}"));
    let jni = Arc::new(Jni::new(env.vm(), setup));
    jni.check_calls(checked);
    assert!(env.vm().set_native_linker(jni.clone()));
    (env, jni, out)
}

/// Compares what the program has printed with the file beside its source.
pub fn compare(text: &str) {
    let expected = include_str!("../../../../tests/fixtures/jni/Jni.expected").replace("\r\n", "\n");
    for (i, (got, want)) in text.lines().zip(expected.lines()).enumerate() {
        assert_eq!(got, want, "line {}\n{text}", i + 1);
    }
    assert_eq!(text.lines().count(), expected.lines().count(), "{text}");
}
