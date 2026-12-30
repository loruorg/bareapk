//! Runs a command line on a device without an app: `sh 'ls -l /'`. Without a command it reads commands from the input.
//! `sh --folder DIR ...` shows a folder of the host as `/work`.

#[path = "../tests/plain/mod.rs"]
mod plain;

use bareapk_shell::{Shell, Streams, User};

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut folder = None;
    if arguments.first().is_some_and(|a| a == "--folder") {
        folder = arguments.get(1).map(std::path::PathBuf::from);
        arguments.drain(..arguments.len().min(2));
    }
    let shell = Shell::new(plain::Plain::new(folder.as_deref()), User::SHELL);
    let streams = Streams::new(std::io::stdin(), std::io::stdout(), std::io::stderr());
    let code =
        if arguments.is_empty() { shell.interact(streams) } else { shell.run(&arguments.join(" "), streams) };
    std::process::exit(code);
}
