use std::{
    io::{IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
};

use bareapk::{Failure, FailureKind, Result, Runtime};
use bareapk_image::{Abi, Event, License};

pub fn run(
    runtime: &Runtime,
    api: u32,
    abi: Option<Abi>,
    packages: &[PathBuf],
    accept_license: bool,
) -> Result<ExitCode> {
    let mut last = String::new();
    let mut show = |event: Event| {
        let line = match event {
            Event::Download { done, total } => format!("Download {} of {} MB", done >> 20, total >> 20),
            Event::Verify { done, total } => format!("Check {} of {} MB", done >> 20, total >> 20),
            Event::Read { name, .. } => format!("Unpack {name}"),
            Event::Finished { bytes, .. } => format!("Installed {} MB\n", bytes >> 20),
            _ => return true,
        };
        if line != last {
            eprint!("\r{line:<60}");
            last = line;
        }
        true
    };
    let mut accept = |license: &License| accept_license || ask(license);
    let platform = match abi {
        Some(abi) => runtime.install_abi(api, abi, &mut accept, &mut show)?,
        None if packages.is_empty() => runtime.install_platform(api, &mut accept, &mut show)?,
        None => runtime.install_platform_from(packages, &mut show)?,
    };
    let made = bareapk::prepare::after_setup(runtime.program(), &platform.folder);
    if let Err(failure) = made {
        eprintln!("{failure}");
    }
    let abis: Vec<_> = platform.info.abis.iter().map(|abi| abi.name()).collect();
    println!("Android {} for {} is in {}", platform.info.release, abis.join(", "), platform.folder.display());
    if bareapk_web::browser::find().is_none() {
        println!(
            "This computer has no Chrome, Chromium, Edge or Brave. Apps that show web pages need one of them. Firefox and Safari do not work."
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// True when the libraries that an app lacks can be added now: the failure names them, and somebody can accept the license.
pub fn can_add(failure: &Failure, accept_license: bool) -> bool {
    failure.kind == FailureKind::MissingAbi && (accept_license || std::io::stdin().is_terminal())
}

/// Adds the libraries that a failure names to the platform that apps use.
pub fn add(runtime: &Runtime, failure: &Failure, accept_license: bool) -> Result<()> {
    let abi = failure.abi.as_deref().and_then(|abi| abi.parse().ok());
    let platform = runtime.platforms().into_iter().next();
    // A platform folder that somebody has given with an option is not changed.
    let used = platform.filter(|p| runtime.image().is_ok_and(|image| image == p.folder));
    let (Some(abi), Some(platform)) = (abi, used) else { return Err(failure.clone()) };
    run(runtime, platform.info.api, Some(abi), &[], accept_license).map(drop)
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
