//! Runs a program of Android on this computer.
//!
//! `cargo run --release -p bareapk-native --example run -- --image DIR [--abi TYPE] [--interpret] [--code DIR] program [arguments]`
//!
//! `program` is a file of the host. Its folder is `/data/local/tmp` in the guest, and libraries in it are found.
//! `--code` keeps translations in a folder for the next run.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use bareapk_native::{Abi, Exit, Process, Start};
use bareapk_os::abi::*;
use bareapk_os::{AndroidLayout, HostFolder, Mount, Os, OsConfig};

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1).peekable();
    let mut image = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from);
    if arguments.peek().is_some_and(|a| a == "--image") {
        arguments.next();
        image = arguments.next().map(PathBuf::from);
    }
    let mut abi = Abi::Arm64;
    if arguments.next_if(|a| a == "--abi").is_some() {
        let name = arguments.next().unwrap_or_default();
        let Some(known) = Abi::from_name(&name) else {
            eprintln!("error: {name} is not a processor type of guests");
            return ExitCode::FAILURE;
        };
        abi = known;
    }
    let interpret_only = arguments.next_if(|a| a == "--interpret").is_some();
    let code_folder = arguments.next_if(|a| a == "--code").and_then(|_| arguments.next()).map(PathBuf::from);
    let start = Start { abi, interpret_only, code_folder, ..Start::default() };
    let (Some(image), Some(program)) = (image, arguments.next().map(PathBuf::from)) else {
        eprintln!("usage: run --image DIR [--abi TYPE] [--interpret] [--code DIR] program [arguments]");
        return ExitCode::FAILURE;
    };
    match run(image, program, arguments.collect(), start) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    image: PathBuf,
    program: PathBuf,
    arguments: Vec<String>,
    start: Start,
) -> Result<u8, Box<dyn std::error::Error>> {
    let program = program.canonicalize()?;
    let folder = program.parent().ok_or("the program has no folder")?;
    let name = program.file_name().and_then(|n| n.to_str()).ok_or("the name of the program is not text")?;
    let profile = std::env::temp_dir().join(format!("bareapk-run-{}", std::process::id()));
    let mut config = OsConfig::android(&AndroidLayout {
        image,
        profile: profile.clone(),
        package: "org.example".into(),
        app_dir: "/data/app/example".into(),
        apks: vec![],
        abi: start.abi.name().into(),
    })?;
    config.mounts.push(Mount::host("/data/local/tmp", HostFolder::read_only(folder)));
    let os = Os::new(config)?;
    os.open("/dev/null", O_RDONLY, 0)?;
    let mut readers = vec![];
    for error in [false, true] {
        let (r, w) = os.pipe2(O_CLOEXEC)?;
        let (to_read, to_write) = (os.dup_from(r, 100, true)?, 1 + error as i32);
        os.close(r)?;
        if w != to_write {
            os.dup2(w, to_write, false)?;
            os.close(w)?;
        }
        let os = os.clone();
        readers.push(std::thread::spawn(move || {
            let mut b = vec![0; 65536];
            while let Ok(n @ 1..) = os.read(to_read, &mut b) {
                let written = if error {
                    std::io::stderr().write_all(&b[..n])
                } else {
                    let mut out = std::io::stdout();
                    out.write_all(&b[..n]).and_then(|()| out.flush())
                };
                if written.is_err() {
                    break;
                }
            }
        }));
    }
    let environment = [os.environment(), &[("LD_LIBRARY_PATH".into(), "/data/local/tmp".into())]].concat();
    let start = Start { environment: Some(environment), arguments, ..start };
    let (process, exit) = Process::execute(os.clone(), &format!("/data/local/tmp/{name}"), &start)?;
    os.close_range(1, 2, false)?;
    for r in readers {
        let _ = r.join();
    }
    for (what, count) in process.missing() {
        eprintln!("missing: {what} ({count} times)");
    }
    std::fs::remove_dir_all(profile)?;
    Ok(match exit {
        Exit::Process(code) | Exit::Thread(code) => code as u8,
        Exit::Signal { number, report } => {
            eprintln!("{report}");
            128 + number as u8
        }
        Exit::Gate(_) => 0,
    })
}
