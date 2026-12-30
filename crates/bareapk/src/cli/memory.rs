//! `bareapk memory`: what the memory of an app is used for.

use std::{path::PathBuf, process::ExitCode, time::Duration};

use bareapk::{Event, MemoryReport, Result, Runtime};
use clap::Args;

#[derive(Args)]
pub struct Arguments {
    /// An APK, or an archive with split APKs (.apks, .xapk, .apkm).
    apk: PathBuf,
    /// Seconds after the first picture.
    #[arg(long, default_value_t = 6.0)]
    after: f64,
    /// Size of the screen in pixels.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = super::size, default_value = "720x1280")]
    size: (u32, u32),
    /// Density of the screen in dots per inch.
    #[arg(long, default_value_t = 320)]
    density: u32,
    /// Show which code has the memory of the allocator. The app gets slower.
    #[arg(long)]
    code: bool,
    /// Lines of each list.
    #[arg(long, default_value_t = 40)]
    lines: usize,
    /// Print JSON.
    #[arg(long)]
    json: bool,
}

const NO_PICTURE: Duration = Duration::from_secs(60);

pub fn run(runtime: &Runtime, arguments: Arguments) -> Result<ExitCode> {
    let (width, height) = arguments.size;
    let app = runtime
        .app(arguments.apk)
        .profile("memory")
        .screen(width, height, arguments.density)
        .trace_memory(arguments.code)
        .start()?;
    let events = app.events();
    loop {
        match events.next_within(NO_PICTURE) {
            Some(Event::FirstFrame { .. }) => break,
            Some(_) => {}
            None => {
                eprintln!("The app has shown no picture.");
                break;
            }
        }
    }
    std::thread::sleep(Duration::try_from_secs_f64(arguments.after).unwrap_or_default());
    let report = app.memory()?;
    if arguments.json {
        println!("{:#}", serde_json::json!(report));
    } else {
        print(&report, arguments.lines);
    }
    Ok(ExitCode::SUCCESS)
}

fn print(report: &MemoryReport, lines: usize) {
    let kilobytes = |bytes: u64| bytes.div_ceil(1024);
    let sum = |f: fn(&bareapk::MemoryPart) -> u64| report.parts.iter().map(f).sum::<u64>();
    println!("{:>10} {:>10}  KB", "dirty", "resident");
    println!("{:>10} {:>10}  all", kilobytes(sum(|p| p.dirty)), kilobytes(sum(|p| p.resident)));
    for part in report.parts.iter().take(lines) {
        println!("{:>10} {:>10}  {}", kilobytes(part.dirty), kilobytes(part.resident), part.name);
    }
    println!(
        "\nAllocator: {} KB in objects, {} KB between them, {} KB in free pages",
        kilobytes(report.heap_objects),
        kilobytes(report.heap_gaps),
        kilobytes(report.heap_free)
    );
    for site in report.sites.iter().take(lines) {
        println!("{:>10}  {}", kilobytes(site.bytes), site.functions.join(" < "));
    }
}
