//! Developer commands. Each command is one module.

mod app_fixtures;
mod apps;
mod bindings;
mod cts;
mod facts;
mod java_fixtures;
mod licenses;
mod native_fixtures;
mod no_c;
mod profile;
mod smooth;
mod sound;
mod start_classes;
mod survey;
mod version;
mod web_platform;
mod web_roots;
mod window;

use std::process::ExitCode;

/// Name, help and function of each command.
const COMMANDS: &[Command] = &[
    ("app-fixtures", "Build the apps of tests/fixtures/apps. Names pick some.", app_fixtures::run),
    (
        "apps",
        "Use real apps as the scripts of tests/apps say: `apps FOLDER [NAME...]`. Without a folder it prints its options.",
        apps::run,
    ),
    (
        "bindings",
        "Write the generated methods of the language packages. `--check` only compares, `--program FILE` is a finished `bareapk`.",
        bindings::run,
    ),
    (
        "cts",
        "Run Android's own tests of the core library: `cts FOLDER [JOBS] [TEXT]`. TEXT picks classes by a part of their name.",
        cts::run,
    ),
    (
        "facts",
        "Ask an app for each fact about the phone in every way, and show those with more than one answer: `facts --program FILE --device FILE`.",
        facts::run,
    ),
    (
        "java-fixtures",
        "Build the programs of tests/fixtures/java and run them on the JVM. Names pick some to run.",
        java_fixtures::run,
    ),
    (
        "native-fixtures",
        "Build the guest programs of tests/fixtures/native with the NDK. Names pick some.",
        native_fixtures::run,
    ),
    ("licenses", "Write the licenses of the crates in the program: `licenses FILE [TARGET]`.", licenses::run),
    ("no-c", "Fail when a dependency compiles C on a system that the project builds for.", no_c::run),
    (
        "profile",
        "Find the methods of the platform that apps use most, for code ahead of time: `profile FOLDER [JOBS]`.",
        profile::run,
    ),
    (
        "smooth",
        "Measure how even an app moves in a window on Linux, and how fast it answers a click: `smooth APK --title NAME --program FILE`. Without an APK it prints its options.",
        smooth::run,
    ),
    (
        "sound",
        "Listen to steady tones on Linux and count the gaps: `sound APK --program FILE`. Without an APK it prints its options.",
        sound::run,
    ),
    (
        "start-classes",
        "Find the classes of the platform that a start image has: `start-classes FOLDER [JOBS]`.",
        start_classes::run,
    ),
    (
        "survey",
        "Run all APKs of a folder and say how far each one gets: `survey FOLDER [SECONDS]`.",
        survey::run,
    ),
    (
        "version",
        "Set the version of all packages, for example `version 1.2.3`. `--check` only compares.",
        version::run,
    ),
    (
        "web-platform",
        "Make the platform files of the web demo from open sources: `web-platform FOLDER [LIST...]`. Alone it prints its options.",
        web_platform::run,
    ),
    (
        "web-roots",
        "Let the collector see the references of a program for the web: `web-roots FROM.wasm TO.wasm`.",
        web_roots::run,
    ),
    (
        "window",
        "Use an app in a window as a person does: `window APK --title NAME --program FILE`. Without an APK it prints its options.",
        window::run,
    ),
];

type Command = (&'static str, &'static str, fn(&[String]) -> Result<(), String>);

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let name = arguments.first().map_or("--help", String::as_str);
    if matches!(name, "--help" | "-h" | "help") {
        println!("usage: cargo xtask <command>\n");
        for (name, help, _) in COMMANDS {
            println!("  {name:16} {help}");
        }
        return ExitCode::SUCCESS;
    }
    let Some((_, _, run)) = COMMANDS.iter().find(|(known, _, _)| *known == name) else {
        eprintln!("error: no command named `{name}`. Run `cargo xtask --help` for the list.");
        return ExitCode::FAILURE;
    };
    match run(&arguments[1..]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}
