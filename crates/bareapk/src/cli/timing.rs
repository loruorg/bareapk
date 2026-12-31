//! `bareapk run --timing`: the parts of a start as a table.

use bareapk::StartPart;

fn line(name: &str, ms: f64, all: f64, cpu_ms: f64, page_faults: u64) {
    println!("{name:<12} {ms:>9.2} {all:>9.2} {cpu_ms:>9.2} {page_faults:>8}");
}

pub fn print(parts: &[StartPart]) {
    println!("{:<12} {:>9} {:>9} {:>9} {:>8}", "part", "ms", "until", "cpu ms", "faults");
    let mut all = StartPart::default();
    for part in parts {
        all.ms += part.ms;
        all.cpu_ms += part.cpu_ms;
        all.page_faults += part.page_faults;
        line(&part.name, part.ms, all.ms, part.cpu_ms, part.page_faults);
    }
    line("all", all.ms, all.ms, all.cpu_ms, all.page_faults);
}
