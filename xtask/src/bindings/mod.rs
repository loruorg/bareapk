//! Generated parts of the language packages: one method for each action and for each thing that needs no app, and the options that
//! start an app. The tables of the page about the phone come from here too.
//!
//! The tables come from `bareapk actions`, so a package cannot differ from the program.

mod csharp;
mod go;
mod java;
mod javascript;
mod model;
mod phone;
mod python;
mod ruby;

use std::{path::Path, process::Command};

use self::model::Api;

type Generator = fn(&Api) -> String;

const FILES: &[(&str, Generator)] = &[
    ("bindings/python/src/bareapk/_generated.py", python::generate),
    ("bindings/javascript/src/generated.ts", javascript::generate),
    ("bindings/go/generated.go", go::generate),
    ("bindings/java/src/main/java/com/bareapk/Actions.java", java::actions),
    ("bindings/java/src/main/java/com/bareapk/Methods.java", java::methods),
    ("bindings/java/src/main/java/com/bareapk/StartOptions.java", java::options),
    ("bindings/csharp/src/Generated.cs", csharp::generate),
    ("bindings/ruby/lib/bareapk/generated.rb", ruby::generate),
];

/// The page about the option `device`.
const PHONE: &str = "docs/device.md";

pub fn run(arguments: &[String]) -> Result<(), String> {
    let check = arguments.iter().any(|argument| argument == "--check");
    let program = arguments.iter().skip_while(|argument| *argument != "--program").nth(1);
    let mut command = Command::new(program.map_or(env!("CARGO"), String::as_str));
    if program.is_none() {
        command.args(["run", "--quiet", "--package", "bareapk", "--bin", "bareapk", "--"]);
    }
    let output =
        command.arg("actions").output().map_err(|error| format!("cannot run {command:?}: {error}"))?;
    if !output.status.success() {
        return Err(format!("`bareapk actions` failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    let api = Api::parse(&output.stdout)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap_or(Path::new("."));
    let written =
        std::fs::read_to_string(root.join(PHONE)).map_err(|error| format!("cannot read {PHONE}: {error}"))?;
    let made = FILES.iter().map(|(file, generate)| (*file, generate(&api)));
    let made = made.chain([(PHONE, phone::page(&written, &api.device)?)]);
    let mut old = Vec::new();
    for (file, text) in made {
        let path = root.join(file);
        if std::fs::read_to_string(&path).is_ok_and(|current| same(&current, &text)) {
            continue;
        }
        if check {
            old.push(file);
            continue;
        }
        let folder = path.parent().unwrap_or(root);
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|error| format!("cannot write {file}: {error}"))?;
        if file.ends_with(".go") {
            // Without Go on this computer the columns are not aligned, and nothing else is different.
            let _ = Command::new("gofmt").arg("-w").arg(&path).status();
        }
        println!("wrote {file}");
    }
    if old.is_empty() {
        Ok(())
    } else {
        Err(format!("run `cargo xtask bindings`. These files are old:\n{}", old.join("\n")))
    }
}

/// Whether two texts differ only in white space: `gofmt` aligns columns, and Windows has other line ends.
fn same(one: &str, other: &str) -> bool {
    one.split_whitespace().eq(other.split_whitespace())
}
