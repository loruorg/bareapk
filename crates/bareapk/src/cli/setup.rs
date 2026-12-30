use std::{
    io::{IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
};

use bareapk::{Result, Runtime};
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
    Ok(ExitCode::SUCCESS)
}

fn ask(license: &License) -> bool {
    println!("{}\n", license.text);
    if !std::io::stdin().is_terminal() {
        eprintln!("Nobody can answer here. Read the licence above, then use --accept-license.");
        return false;
    }
    print!("These files come from Google. Do you accept this licence? [y/N] ");
    let mut answer = String::new();
    let asked = std::io::stdout().flush().and_then(|()| std::io::stdin().read_line(&mut answer));
    asked.is_ok() && matches!(answer.trim(), "y" | "Y" | "yes")
}
