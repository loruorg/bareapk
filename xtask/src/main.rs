//! Developer commands. Each command is one module.

use std::process::ExitCode;

fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    match command.as_deref() {
        None | Some("--help" | "help") => {
            println!("usage: cargo xtask <command>\n\nNo commands yet.");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("error: no command named `{other}`. Run `cargo xtask --help` for the list.");
            ExitCode::FAILURE
        }
    }
}
