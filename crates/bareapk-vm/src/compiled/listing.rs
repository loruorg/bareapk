//! Names of machine code for `perf`, the profiler of Linux.
//!
//! `perf` looks for code that is in no file in `/tmp/perf-PID.map`. Each line there has the address and the length of a piece in
//! hexadecimal digits, and its name. Code of a file would have no names, so such a file is copied into memory and not mapped.

use std::fs::File;
use std::io::{self, Write};
use std::sync::Mutex;
use std::sync::atomic::Ordering::*;

use super::Unit;
use super::ahead::Part;
use crate::Vm;

pub(crate) struct Listing(Mutex<File>);

impl Listing {
    pub fn new() -> io::Result<Listing> {
        let path = format!("/tmp/perf-{}.map", bareapk_mem::process_id());
        // Another process can have had this number before. A new file does not follow a link that somebody has put there.
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        Ok(Listing(Mutex::new(File::create_new(path)?)))
    }

    fn add(&self, lines: &str) {
        let mut file = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = file.write_all(lines.as_bytes()) {
            eprintln!("perf gets no more names of machine code: {e}");
        }
    }
}

impl Vm {
    fn line(&self, unit: &Unit, note: &str) -> String {
        let at = self.space().at(unit.entry.load(Relaxed)) as usize;
        format!("{at:x} {:x} {}{note}\n", unit.size(), self.method_at(unit.method).full_name())
    }

    /// Tells the profiler of code that is ready.
    pub(super) fn list_code(&self, unit: &Unit, note: &str) {
        if let Some(listing) = &self.listing {
            listing.add(&self.line(unit, note));
        }
    }

    /// The same for all code of a mapped file. Its classes must be there already.
    pub(crate) fn list_ahead(&self, part: Part) {
        if let Some(listing) = &self.listing {
            let units = self.units_ahead(part).iter().filter(|u| u.size() != 0);
            listing.add(&units.map(|u| self.line(u, " (made ahead)")).collect::<String>());
        }
    }
}
