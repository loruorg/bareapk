//! Guest programs from `tests/fixtures/native`, compared with what `qemu-aarch64` prints for them.

#[path = "common/session.rs"]
mod session;

use std::path::{Path, PathBuf};
use std::time::Instant;

use bareapk_native::{Exit, Process, Start};
use bareapk_os::abi::*;
use bareapk_os::{AndroidLayout, HostFolder, Mount, Os, OsConfig};

/// The folder that `cargo xtask native-fixtures` fills.
fn built() -> Option<PathBuf> {
    let target = std::env::var_os("BAREAPK_FIXTURES").map(PathBuf::from).or_else(|| {
        // The test program is in `<target>/debug/...`.
        let exe = std::env::current_exe().ok()?;
        exe.ancestors().map(|a| a.join("fixtures")).find(|p| p.is_dir())
    });
    let folder = target.map(|t| t.join("native")).filter(|p| p.is_dir());
    if folder.is_none() {
        eprintln!("SKIPPED: run `cargo xtask native-fixtures` first");
    }
    folder
}

struct Run {
    output: String,
    exit: Exit,
    missing: Vec<(String, u64)>,
}

/// Runs a program and collects what it prints.
fn run(name: &str, arguments: &[&str]) -> Option<Run> {
    let (image, folder) = (session::image()?, built()?);
    let dir = std::env::temp_dir().join(format!("bareapk-program-{}-{name}", std::process::id()));
    let layout = AndroidLayout {
        image,
        profile: dir.clone(),
        package: session::PACKAGE.into(),
        app_dir: session::APP.into(),
        apks: vec![],
        abi: "arm64-v8a".into(),
    };
    let mut config = OsConfig::android(&layout).unwrap();
    config.mounts.push(Mount::host("/data/local/tmp", HostFolder::read_only(folder)));
    let os = Os::new(config).unwrap();
    // Descriptors 0, 1 and 2.
    os.open("/dev/null", O_RDONLY, 0).unwrap();
    let (r, w) = os.pipe2(O_CLOEXEC).unwrap();
    os.dup2(w, 2, false).unwrap();
    let r = os.dup_from(r, 100, true).unwrap();
    os.close(1).unwrap();
    os.dup2(2, 1, false).unwrap();
    let reader = {
        let os = os.clone();
        std::thread::spawn(move || {
            let (mut all, mut b) = (vec![], vec![0; 4096]);
            while let Ok(n @ 1..) = os.read(r, &mut b) {
                all.extend_from_slice(&b[..n]);
            }
            all
        })
    };
    let start = Start {
        environment: vec![("LD_LIBRARY_PATH".into(), "/data/local/tmp".into())],
        arguments: arguments.iter().map(|a| a.to_string()).collect(),
        ..Start::default()
    };
    let path = format!("/data/local/tmp/{name}");
    let guest = {
        let os = os.clone();
        // As much stack as a main thread has.
        let thread = std::thread::Builder::new().stack_size(8 << 20);
        thread.spawn(move || Process::execute(os, &path, &start).unwrap_or_else(|e| panic!("{e}"))).unwrap()
    };
    let (process, exit) = guest.join().unwrap();
    os.close(1).unwrap();
    os.close(2).unwrap();
    let output = String::from_utf8_lossy(&reader.join().unwrap()).into_owned();
    let _ = std::fs::remove_dir_all(dir);
    Some(Run { output, exit, missing: process.missing() })
}

fn compare(name: &str, exit: Exit) {
    let begin = Instant::now();
    let Some(r) = run(name, &[]) else { return };
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/native");
    let expected =
        std::fs::read_to_string(folder.join(format!("{name}.expected"))).unwrap().replace("\r\n", "\n");
    if let Exit::Signal { report, number } = &r.exit
        && !matches!(exit, Exit::Signal { number: n, .. } if n == *number)
    {
        panic!("{}\n{report}", r.output);
    }
    for (i, (a, b)) in r.output.lines().zip(expected.lines()).enumerate() {
        assert_eq!(a, b, "line {} of {name}", i + 1);
    }
    assert_eq!(r.output.lines().count(), expected.lines().count(), "{}", r.output);
    match (&r.exit, &exit) {
        (Exit::Signal { number: a, .. }, Exit::Signal { number: b, .. }) => assert_eq!(a, b),
        (a, b) => assert_eq!(a, b),
    }
    assert_eq!(r.missing, vec![], "{name}");
    eprintln!("{name}: {:?}", begin.elapsed());
}

#[test]
fn basic() {
    compare("basic", Exit::Process(7));
}

#[test]
fn floats() {
    compare("floats", Exit::Process(0));
}

#[test]
fn neon() {
    compare("neon", Exit::Process(0));
}

#[test]
fn crypto() {
    compare("crypto", Exit::Process(0));
}

#[test]
fn threads() {
    compare("threads", Exit::Process(0));
}

#[test]
fn signals() {
    compare("signals", Exit::Signal { number: 6, report: "".into() });
}

#[test]
fn cxx() {
    compare("cxx", Exit::Process(0));
}

#[test]
fn linux() {
    compare("linux", Exit::Process(0));
}

#[test]
fn loader() {
    compare("loader", Exit::Process(0));
}

#[test]
fn bench() {
    compare("bench", Exit::Process(0));
}

/// Prints the times of the parts, for `docs/performance.md`: `cargo test --release -- --ignored speed --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn speed() {
    let scale = std::env::var("SCALE").unwrap_or_else(|_| "20".into());
    if let Some(r) = run("bench", &[&scale]) {
        println!("{}", r.output);
    }
}
