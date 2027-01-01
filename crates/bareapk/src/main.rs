//! The `bareapk` program.

mod cli;

use std::process::ExitCode;

#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

fn main() -> ExitCode {
    bareapk_mem::prepare_process();
    #[cfg(target_os = "macos")]
    if let Some(code) = bareapk::links::run_bundle() {
        return code;
    }
    match cli::run() {
        Ok(code) => code,
        Err(failure) => {
            eprintln!("error: {failure}");
            ExitCode::FAILURE
        }
    }
}
