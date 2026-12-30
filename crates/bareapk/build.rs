//! Options for the linker of the program.

use std::env::var;
use std::path::Path;
use std::process::{Command, Stdio};

/// Where the program lies: above 4 GB, because lower addresses are those of guests with 32 bits.
const PLACE: &str = "0x1000000000";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |name: &str, value: &str| var(name).is_ok_and(|v| v == value);
    // Linux corrects each address in the constants of a program that can lie anywhere, at each start and in memory of the
    // process: 2 MB for each session. A program with a fixed place shares them with all others. macOS and Windows do the same
    // in a way that shares them already.
    if !is("CARGO_CFG_TARGET_OS", "linux") || !is("CARGO_CFG_TARGET_ENV", "gnu") {
        return;
    }
    // Linkers have two names for the place. One that knows none of them still makes a program that works.
    let names = ["--image-base", "-Ttext-segment"];
    if let Some(name) = names.into_iter().find(|name| links_with(name)) {
        for argument in arguments(name) {
            println!("cargo:rustc-link-arg-bin=bareapk={argument}");
        }
    }
}

/// The options go around the compiler driver, whose start files for fixed programs only work below 2 GB.
fn arguments(name: &str) -> [String; 2] {
    ["-Wl,-no-pie".into(), format!("-Wl,{name}={PLACE}")]
}

/// If the linker makes a small program with the option.
fn links_with(name: &str) -> bool {
    let (Ok(rustc), Ok(target), Ok(folder)) = (var("RUSTC"), var("TARGET"), var("OUT_DIR")) else {
        return false;
    };
    let source = Path::new(&folder).join("place.rs");
    if std::fs::write(&source, "fn main() {}\n").is_err() {
        return false;
    }
    let mut command = Command::new(rustc);
    command.arg("--target").arg(target).arg("-o").arg(Path::new(&folder).join("place")).arg(&source);
    if let Ok(linker) = var("RUSTC_LINKER") {
        command.arg(format!("-Clinker={linker}"));
    }
    command.args(arguments(name).map(|argument| format!("-Clink-arg={argument}")));
    command.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}
