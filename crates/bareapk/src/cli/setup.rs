use std::{
    io::{IsTerminal, Write},
    process::ExitCode,
};

use bareapk::{
    Failure, FailureKind, Result, Runtime,
    setup::{Setup, SetupEvent},
};
use bareapk_image::{Abi, License};

/// How the events of a setup are shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Show {
    /// One line that changes.
    Text,
    /// A line of JSON for each event.
    Json,
}

pub fn run(runtime: &Runtime, what: &Setup, accept_license: bool, show: Show) -> Result<ExitCode> {
    match show {
        Show::Text => with_text(runtime, what, accept_license),
        Show::Json => with_json(runtime, what, accept_license),
    }
}

fn with_json(runtime: &Runtime, what: &Setup, accept_license: bool) -> Result<ExitCode> {
    let mut show = |event: SetupEvent| {
        let mut output = std::io::stdout().lock();
        // Nobody who reads the events is left, so the setup ends too.
        writeln!(output, "{}", serde_json::json!(event)).and_then(|()| output.flush()).is_ok()
    };
    Ok(match runtime.set_up(what, &mut |_| accept_license, &mut show) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            show(SetupEvent::Failed { error });
            ExitCode::FAILURE
        }
    })
}

fn with_text(runtime: &Runtime, what: &Setup, accept_license: bool) -> Result<ExitCode> {
    let mut last = String::new();
    let mut show = |event: SetupEvent| {
        let line = match event {
            SetupEvent::Waiting => "Another setup runs. This one waits for it".to_owned(),
            SetupEvent::Download { done, total } => format!("Download {} of {} MB", done >> 20, total >> 20),
            SetupEvent::Interrupted { seconds } => {
                format!("The network does not work. Next try in {seconds} s")
            }
            SetupEvent::Verify { done, total } => format!("Check {} of {} MB", done >> 20, total >> 20),
            SetupEvent::Unpack { name, .. } => format!("Unpack {name}"),
            SetupEvent::Prepare => "Prepare the first start".to_owned(),
            SetupEvent::Finished { warning } => {
                eprintln!("\r{:<60}", "Done");
                warning.iter().for_each(|warning| eprintln!("{warning}"));
                return true;
            }
            _ => return true,
        };
        if line != last {
            eprint!("\r{line:<60}");
            last = line;
        }
        true
    };
    let mut accept = |license: &License| accept_license || ask(license);
    let platform = runtime.set_up(what, &mut accept, &mut show)?;
    let abis: Vec<_> = platform.info.abis.iter().map(|abi| abi.name()).collect();
    println!("Android {} for {} is in {}", platform.info.release, abis.join(", "), platform.folder.display());
    let browser = runtime.browser_status();
    match (&browser.path, &browser.message) {
        (Some(path), _) => println!("Web pages of apps use {}", path.display()),
        (None, message) => println!(
            "Apps that show web pages will not work: {}",
            message.as_deref().unwrap_or("there is no browser")
        ),
    }
    Ok(ExitCode::SUCCESS)
}

/// True when the libraries that an app lacks can be added now: the failure names them, and somebody can accept the license.
pub fn can_add(failure: &Failure, accept_license: bool) -> bool {
    failure.kind == FailureKind::MissingAbi && (accept_license || std::io::stdin().is_terminal())
}

/// Adds the libraries that a failure names to the platform that apps use.
pub fn add(runtime: &Runtime, failure: &Failure, accept_license: bool) -> Result<()> {
    let abi: Option<Abi> = failure.abi.as_deref().and_then(|abi| abi.parse().ok());
    let platform = runtime.platforms().into_iter().next();
    // A platform folder that somebody has given with an option is not changed.
    let used = platform.filter(|p| runtime.image().is_ok_and(|image| image == p.folder));
    let (Some(abi), Some(platform)) = (abi, used) else { return Err(failure.clone()) };
    let what =
        Setup { api: Some(platform.info.api), abi: Some(abi), without_browser: true, ..Setup::default() };
    run(runtime, &what, accept_license, Show::Text).map(drop)
}

fn ask(license: &License) -> bool {
    println!("{}\n", license.text);
    if !std::io::stdin().is_terminal() {
        eprintln!("Nobody can answer here. Read the license above, then use --accept-license.");
        return false;
    }
    print!("These files come from Google. Do you accept this license? [y/N] ");
    let mut answer = String::new();
    let asked = std::io::stdout().flush().and_then(|()| std::io::stdin().read_line(&mut answer));
    asked.is_ok() && matches!(answer.trim(), "y" | "Y" | "yes")
}
