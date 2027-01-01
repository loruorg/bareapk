//! Guest programs from `tests/fixtures/native`, compared with what the same program prints on Linux: with `qemu-aarch64` or
//! `qemu-arm`, and x86-64 programs without help.

#[path = "common/session.rs"]
mod session;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bareapk_native::{Abi, Exit, Process, Start};
use bareapk_os::abi::*;
use bareapk_os::{AndroidLayout, HostFolder, Mount, Os, OsConfig};

/// The folder that `cargo xtask native-fixtures` fills.
fn built(abi: Abi) -> Option<PathBuf> {
    let target = std::env::var_os("BAREAPK_FIXTURES").map(PathBuf::from).or_else(|| {
        // The test program is in `<target>/debug/...`.
        let exe = std::env::current_exe().ok()?;
        exe.ancestors().map(|a| a.join("fixtures")).find(|p| p.is_dir())
    });
    let name = if abi == Abi::Arm64 { "native".to_owned() } else { format!("native-{}", abi.name()) };
    let folder = target.map(|t| t.join(name)).filter(|p| p.is_dir());
    if folder.is_none() {
        eprintln!("SKIPPED: run `cargo xtask native-fixtures` first");
    }
    folder
}

/// What a program prints on Linux.
fn expected(abi: Abi, name: &str) -> &'static str {
    macro_rules! text {
        ($name:literal) => {
            include_str!(concat!("../../../tests/fixtures/native/", $name, ".expected"))
        };
    }
    match (name, abi) {
        // The sizes of some types.
        ("basic", Abi::Arm32) => text!("basic.armeabi-v7a"),
        ("arm32", _) => text!("arm32"),
        ("basic", _) => text!("basic"),
        ("bench", _) => text!("bench"),
        ("children", _) => text!("children"),
        ("crypto", _) => text!("crypto"),
        ("cxx", Abi::Arm32) => text!("cxx.armeabi-v7a"),
        ("cxx", _) => text!("cxx"),
        // The sign of a NaN that a calculation makes is not the same on all processors.
        ("floats", Abi::X86_64) => text!("floats.x86_64"),
        ("floats", Abi::Arm32) => text!("floats.armeabi-v7a"),
        ("floats", _) => text!("floats"),
        ("linux", _) => text!("linux"),
        ("loader", _) => text!("loader"),
        ("neon", _) => text!("neon"),
        ("signals", _) => text!("signals"),
        ("stops", _) => text!("stops"),
        ("terminal", _) => text!("terminal"),
        ("threads", _) => text!("threads"),
        ("timers", _) => text!("timers"),
        _ => panic!("no text for {name}"),
    }
}

struct Run {
    output: String,
    exit: Exit,
    missing: Vec<(String, u64)>,
    /// Pieces of code that this run has translated.
    translations: usize,
    /// All system calls, and those of them that have cost a signal.
    calls: [u64; 2],
}

/// How guest code runs that no processor of the host can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// What runs often is translated.
    Usual,
    Interpreted,
    Translated,
}

/// Runs a program and collects what it prints.
fn run(abi: Abi, name: &str, arguments: &[&str], how: How) -> Option<Run> {
    run_with(abi, name, arguments, how, None)
}

/// The same with a folder where translations stay.
fn run_with(abi: Abi, name: &str, arguments: &[&str], how: How, code: Option<&Path>) -> Option<Run> {
    let (image, folder) = (session::image_for(abi)?, built(abi)?);
    let dir =
        std::env::temp_dir().join(format!("bareapk-program-{}-{abi:?}-{how:?}-{name}", std::process::id()));
    let layout = AndroidLayout {
        image,
        profile: dir.clone(),
        package: session::PACKAGE.into(),
        app_dir: session::APP.into(),
        apks: vec![],
        abi: abi.name().into(),
    };
    let mut config = OsConfig::android(&layout).unwrap();
    let folder = HostFolder { file_mode: 0o755, ..HostFolder::read_only(folder) };
    config.mounts.push(Mount::host("/data/local/tmp", folder));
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
        abi,
        environment: Some(
            [os.environment(), &[("LD_LIBRARY_PATH".into(), "/data/local/tmp".into())]].concat(),
        ),
        arguments: arguments.iter().map(|a| a.to_string()).collect(),
        interpret_only: how == How::Interpreted,
        translate_all: how == How::Translated,
        code_folder: code.map(Path::to_owned),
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
    // The linker of Android 7 warns about a flag that is younger than it, and goes on.
    let output = output
        .lines()
        .filter(|l| !l.starts_with("WARNING: linker: "))
        .fold(String::new(), |all, l| all + l + "\n");
    let _ = std::fs::remove_dir_all(dir);
    let run = Run {
        output,
        exit,
        missing: process.missing(),
        translations: process.translations(),
        calls: [process.system_call_count(), process.refused_call_count()],
    };
    // Code memory and tables go back when nobody holds the process any more. The writer of kept code does it for a moment.
    let last = Arc::downgrade(&process);
    drop(process);
    let begin = Instant::now();
    while last.strong_count() > 0 {
        assert!(begin.elapsed().as_secs() < 5, "somebody still holds the process of {name}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Some(run)
}

fn compare(name: &str, exit: Exit) {
    compare_as(Abi::Arm64, name, exit, How::Usual);
}

/// The same for another processor type.
fn compare_as(abi: Abi, name: &str, exit: Exit, how: How) {
    let begin = Instant::now();
    let Some(r) = run(abi, name, &[], how) else { return };
    check(abi, name, &r, &exit);
    eprintln!("{abi:?} {how:?} {name}: {:?}", begin.elapsed());
}

fn check(abi: Abi, name: &str, r: &Run, exit: &Exit) {
    let expected = expected(abi, name).replace("\r\n", "\n");
    if let Exit::Signal { report, number } = &r.exit
        && !matches!(exit, Exit::Signal { number: n, .. } if n == number)
    {
        panic!("{}\n{report}", r.output);
    }
    for (i, (a, b)) in r.output.lines().zip(expected.lines()).enumerate() {
        assert_eq!(a, b, "line {} of {name}", i + 1);
    }
    assert_eq!(r.output.lines().count(), expected.lines().count(), "{}", r.output);
    match (&r.exit, exit) {
        (Exit::Signal { number: a, .. }, Exit::Signal { number: b, .. }) => assert_eq!(a, b),
        (a, b) => assert_eq!(a, b),
    }
    assert_eq!(r.missing, vec![], "{name}");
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
fn timers() {
    compare("timers", Exit::Process(0));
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
fn children() {
    compare("children", Exit::Process(0));
}

#[test]
fn stops() {
    compare("stops", Exit::Process(0));
}

#[test]
fn terminal() {
    compare("terminal", Exit::Process(0));
}

#[test]
fn bench() {
    compare("bench", Exit::Process(0));
}

macro_rules! programs {
    ($module:ident, $abi:expr, $how:expr) => {
        mod $module {
            use super::*;

            #[test]
            fn basic() {
                compare_as($abi, "basic", Exit::Process(7), $how);
            }

            #[test]
            fn floats() {
                compare_as($abi, "floats", Exit::Process(0), $how);
            }

            #[test]
            fn threads() {
                compare_as($abi, "threads", Exit::Process(0), $how);
            }

            #[test]
            fn signals() {
                compare_as($abi, "signals", Exit::Signal { number: 6, report: "".into() }, $how);
            }

            #[test]
            fn timers() {
                compare_as($abi, "timers", Exit::Process(0), $how);
            }

            #[test]
            fn cxx() {
                compare_as($abi, "cxx", Exit::Process(0), $how);
            }

            #[test]
            fn linux() {
                compare_as($abi, "linux", Exit::Process(0), $how);
            }

            #[test]
            fn loader() {
                compare_as($abi, "loader", Exit::Process(0), $how);
            }

            #[test]
            fn children() {
                compare_as($abi, "children", Exit::Process(0), $how);
            }

            #[test]
            fn stops() {
                compare_as($abi, "stops", Exit::Process(0), $how);
            }

            #[test]
            fn terminal() {
                compare_as($abi, "terminal", Exit::Process(0), $how);
            }

            #[test]
            fn bench() {
                compare_as($abi, "bench", Exit::Process(0), $how);
            }
        }
    };
}

programs!(x86_64, Abi::X86_64, How::Usual);
programs!(x86_64_interpreted, Abi::X86_64, How::Interpreted);
programs!(x86_64_translated, Abi::X86_64, How::Translated);
programs!(arm32, Abi::Arm32, How::Usual);
programs!(arm32_interpreted, Abi::Arm32, How::Interpreted);
programs!(arm32_translated, Abi::Arm32, How::Translated);

/// The kernel sends a signal for a call of code that runs directly, if it is not one of the C library.
#[test]
fn the_c_library_calls_without_signals() {
    let Some(r) = run(Abi::X86_64, "threads", &[], How::Usual) else { return };
    let [all, signals] = r.calls;
    eprintln!("{all} system calls, {signals} signals");
    assert!(all > 20 * signals, "{signals} signals for {all} system calls");
}

/// Programs whose translations are kept, and how they end.
fn kept_programs() -> [(&'static str, Exit); 5] {
    let aborted = Exit::Signal { number: 6, report: "".into() };
    let ended = Exit::Process(0);
    [
        ("threads", ended.clone()),
        ("signals", aborted),
        ("cxx", ended.clone()),
        ("loader", ended.clone()),
        ("bench", ended),
    ]
}

const TRANSLATIONS: &str = "translations: ";

/// One run for [`kept`], which says in the environment what to do.
#[test]
#[ignore = "a part of other tests"]
fn one_run() {
    let [abi, name, folder] = ["ABI", "NAME", "FOLDER"].map(|n| std::env::var(n).unwrap());
    let abi = Abi::ALL.into_iter().find(|a| a.name() == abi).unwrap();
    let (name, exit) = kept_programs().into_iter().find(|p| p.0 == name).unwrap();
    if let Some(r) = run_with(abi, name, &[], How::Translated, Some(Path::new(&folder))) {
        check(abi, name, &r, &exit);
        println!("\n{TRANSLATIONS}{}", r.translations);
    }
}

/// A second run takes its code from files, and a damaged file is no more than a missing one. Each run has a process of its
/// own, as every session has.
fn kept(abi: Abi, name: &str) {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let folder =
        std::env::temp_dir().join(format!("bareapk-code-{}-{}-{name}", std::process::id(), abi.name()));
    let next = || -> Option<usize> {
        let mut test = std::process::Command::new(std::env::current_exe().unwrap());
        test.args(["--exact", "one_run", "--ignored", "--nocapture"]);
        let out = test.env("ABI", abi.name()).env("NAME", name).env("FOLDER", &folder).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{text}{}", String::from_utf8_lossy(&out.stderr));
        text.lines().find_map(|l| l.strip_prefix(TRANSLATIONS)?.parse().ok())
    };
    let Some(before) = next() else { return };
    let files = || std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().path());
    assert!(files().count() > 1, "{:?}", files().collect::<Vec<_>>());
    let now = next().unwrap();
    eprintln!("{} {name}: {before} translations, then {now}", abi.name());
    assert!(now * 10 < before, "{before} translations, then {now}");
    for file in files() {
        let bytes = std::fs::read(&file).unwrap();
        std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    }
    next().unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}

macro_rules! kept_tests {
    ($module:ident, $abi:expr) => {
        mod $module {
            use super::*;

            #[test]
            fn threads() {
                kept($abi, "threads");
            }

            #[test]
            fn signals() {
                kept($abi, "signals");
            }

            #[test]
            fn cxx() {
                kept($abi, "cxx");
            }

            #[test]
            fn loader() {
                kept($abi, "loader");
            }

            #[test]
            fn bench() {
                kept($abi, "bench");
            }
        }
    };
}

kept_tests!(kept_arm64, Abi::Arm64);
kept_tests!(kept_arm32, Abi::Arm32);

/// Random instructions of both instruction sets of 32-bit Arm.
#[test]
fn arm32_instructions() {
    compare_as(Abi::Arm32, "arm32", Exit::Process(0), How::Interpreted);
}

#[test]
fn arm32_instructions_translated() {
    compare_as(Abi::Arm32, "arm32", Exit::Process(0), How::Translated);
}

/// Prints the times of the parts, for `docs/performance.md`: `cargo test --release -- --ignored speed --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn speed() {
    let scale = std::env::var("SCALE").unwrap_or_else(|_| "20".into());
    for abi in Abi::ALL {
        if let Some(r) = run(abi, "bench", &[&scale], How::Usual) {
            println!("{}\n{}", abi.name(), r.output);
        }
    }
}
