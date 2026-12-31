//! BareAPK as a program for a browser, which shows apps on a web page.
//!
//! The host is a page, or Node for tests and for the build of the page. This crate has nothing for other systems.

#[cfg(target_os = "wasi")]
mod check;
#[cfg(target_os = "wasi")]
mod gl;
#[cfg(target_os = "wasi")]
mod host;
#[cfg(target_os = "wasi")]
mod image;
#[cfg(target_os = "wasi")]
mod java;
// Its tests run on all systems.
#[cfg(any(test, target_os = "wasi"))]
mod screen;
#[cfg(target_os = "wasi")]
mod session;
#[cfg(target_os = "wasi")]
mod sound;

/// The allocator of the C library makes threads wait for each other.
#[cfg(target_os = "wasi")]
#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

#[cfg(target_os = "wasi")]
fn main() -> std::process::ExitCode {
    // The runtime has a fixed place in memory, so it takes that before anybody else takes much.
    if let Err(error) = bareapk_vm::prepare_memory() {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["files"] => check::files(),
        ["java", image, programs, class] => java::run(image.as_ref(), programs.as_ref(), class, false),
        ["harried", image, programs, class] => java::run(image.as_ref(), programs.as_ref(), class, true),
        ["image", platform] => image::run(platform.as_ref(), None),
        ["image", platform, list] => image::run(platform.as_ref(), Some(list.as_ref())),
        ["session"] => session::run(),
        _ => Err("usage: session, files, image PLATFORM [LIST], or java|harried PLATFORM FOLDER CLASS with programs.dex in FOLDER".into()),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{text}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "wasi"))]
fn main() {
    eprintln!("this program is for the target wasm32-wasip1-threads");
}
