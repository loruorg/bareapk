//! Lists, downloads and unpacks platform packages.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use bareapk_image::{Abi, Event, Options, PackageFile, add_abi, build};

const USAGE: &str = "usage: image list
       image download PLATFORM ABI FOLDER [--accept-license]
       image build FOLDER PACKAGE.zip...
       image add FOLDER ABI PACKAGE.zip";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn show(event: Event) -> bool {
    match event {
        Event::Download { done, total } => eprint!("\rdownload {} of {} MB ", done >> 20, total >> 20),
        Event::Verify { done, total } => eprint!("\rcompare {} of {} MB ", done >> 20, total >> 20),
        Event::Read { name, done, total } => eprintln!("[{done}/{total}] {name}"),
        Event::Finished { files, bytes } => eprintln!("{files} files, {} MB", bytes >> 20),
        _ => {}
    }
    true
}

fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["list"] => list()?,
        ["download", platform, abi, folder] => download(platform, abi.parse()?, folder.as_ref(), false)?,
        ["download", platform, abi, folder, "--accept-license"] => {
            download(platform, abi.parse()?, folder.as_ref(), true)?;
        }
        ["build", folder, ref packages @ ..] if !packages.is_empty() => {
            let packages: Vec<_> = packages.iter().map(PackageFile::local).collect();
            let info = build(&packages, folder.as_ref(), &Options { replace: true }, &mut show)?;
            println!("Android {} (API {}), {:?}", info.release, info.api, info.abis);
        }
        ["add", folder, abi, package] => {
            let info = add_abi(&PackageFile::local(package), abi.parse()?, folder.as_ref(), &mut show)?;
            println!("Android {} (API {}), {:?}", info.release, info.api, info.abis);
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn list() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = bareapk_image::Catalog::fetch(&bareapk_image::Http::new()?)?;
    for package in catalog.packages() {
        println!("{:<52} r{:<3} {:>5} MB", package.id, package.revision, package.size >> 20);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn download(platform: &str, abi: Abi, folder: &Path, yes: bool) -> Result<(), Box<dyn std::error::Error>> {
    let http = bareapk_image::Http::new()?;
    let catalog = bareapk_image::Catalog::fetch(&http)?;
    let package = catalog.find(platform, abi).ok_or("Google's list has no such package")?;
    if !yes {
        println!("{}\n", package.license().text);
        print!("Do you accept this licence? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !answer.trim().eq_ignore_ascii_case("y") {
            return Err("the licence was not accepted".into());
        }
    }
    let file = bareapk_image::download(&http, package, &package.license().accept(), folder, &mut show)?;
    println!("\n{}", file.path.display());
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn list() -> Result<(), Box<dyn std::error::Error>> {
    Err("this build has no network".into())
}

#[cfg(target_arch = "wasm32")]
fn download(_: &str, _: Abi, _: &Path, _: bool) -> Result<(), Box<dyn std::error::Error>> {
    Err("this build has no network".into())
}
