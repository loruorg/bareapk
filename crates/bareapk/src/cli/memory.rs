//! `bareapk memory`: what the memory of an app is used for.

use std::{path::PathBuf, process::ExitCode, time::Duration};

use bareapk::{Event, MemoryReport, Network, Result, Runtime};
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
    /// Draw OpenGL on the processor, without the graphics card.
    #[arg(long)]
    software_graphics: bool,
    /// Give the app no network.
    #[arg(long)]
    offline: bool,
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
        .software_graphics(arguments.software_graphics)
        .network(if arguments.offline { Network::Off } else { Network::Host })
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
    println!("{:>10} {:>10} {:>10}  KB", "dirty", "resident", "promised");
    let line = |dirty, resident, promised, name: &str| {
        println!("{:>10} {:>10} {:>10}  {name}", kilobytes(dirty), kilobytes(resident), kilobytes(promised));
    };
    line(sum(|p| p.dirty), sum(|p| p.resident), sum(|p| p.promised), "all");
    for part in report.parts.iter().take(lines) {
        line(part.dirty, part.resident, part.promised, &part.name);
    }
    println!(
        "\nAllocator: {} KB in objects, {} KB between them, {} KB in free pages",
        kilobytes(report.heap_objects),
        kilobytes(report.heap_gaps),
        kilobytes(report.heap_free)
    );
    println!(
        "Rests: {}, releases of files: {}{}",
        report.rests,
        report.releases,
        if report.asleep { ", the runtime sleeps" } else { "" }
    );
    if !report.card.is_empty() {
        println!("\n{:>10}  on the graphics card", kilobytes(report.card.iter().map(|p| p.size).sum()));
        for part in report.card.iter().take(lines) {
            println!("{:>10}  {}", kilobytes(part.size), part.name);
        }
    }
    if report.sites.is_empty() {
        return;
    }
    println!("\nObjects by source file");
    for (file, bytes) in files(&report.sites).iter().take(lines) {
        println!("{:>10}  {file}", kilobytes(*bytes));
    }
    println!("\nObjects by caller");
    for site in report.sites.iter().take(lines) {
        println!("{:>10}  {}", kilobytes(site.bytes), site.functions.join(" < "));
    }
}

/// The memory that each source file of this program has asked for, for itself or through a library.
fn files(sites: &[bareapk::MemorySite]) -> Vec<(&str, u64)> {
    let mut all = std::collections::BTreeMap::new();
    for site in sites {
        // A function has its place behind it: `new (bareapk-gfx/bitmap.rs:90)`.
        let places = site.functions.iter().filter_map(|f| f.rsplit_once(" (")?.1.split_once(".rs:"));
        let file = places.map(|(file, _)| file).find(|file| file.starts_with("bareapk"));
        *all.entry(file.unwrap_or("unknown")).or_default() += site.bytes;
    }
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    all
}

#[cfg(test)]
mod tests {
    use bareapk::MemorySite;

    #[test]
    fn memory_belongs_to_the_nearest_file_of_the_program() {
        let site = |functions: &[&str], bytes| MemorySite {
            functions: functions.iter().map(|f| f.to_string()).collect(),
            bytes,
            samples: 1,
        };
        let sites = [
            site(&["new (bareapk-gfx/bitmap.rs:90)", "load (bareapk-apk/zip.rs:3)"], 5),
            site(&["Vec<T> (bytemuck-1.25.2/allocation.rs:136)", "copy (bareapk-gfx/bitmap.rs:12)"], 3),
            site(&["build::lookup", "zip (bareapk-apk/zip.rs:8)"], 9),
            site(&["thread"], 1),
        ];
        let expected = [("bareapk-apk/zip", 9), ("bareapk-gfx/bitmap", 8), ("unknown", 1)];
        assert_eq!(super::files(&sites), expected);
    }
}
