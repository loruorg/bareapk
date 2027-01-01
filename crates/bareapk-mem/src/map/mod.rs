//! What the addresses of this process stand for: files, stacks, and memory that got a name.

#[cfg_attr(any(target_os = "linux", target_os = "android"), path = "linux.rs")]
#[cfg_attr(target_vendor = "apple", path = "apple.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "wasi", path = "web.rs")]
mod host;

#[cfg(any(target_vendor = "apple", windows))]
use host::changed_pages;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) use host::own_pages;
pub use host::writable_parts;

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// A mapping with one kind of contents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mapping {
    pub start: usize,
    pub size: usize,
    /// The file, or what the system calls the mapping. Empty for memory without a file.
    pub file: String,
    pub code: bool,
    pub resident: u64,
    pub dirty: u64,
    pub promised: u64,
}

/// The memory of one purpose, in bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    /// Addresses in use.
    pub size: u64,
    /// In the memory of the computer. Files can share this with other processes.
    pub resident: u64,
    /// Changed pages that only this process has.
    pub dirty: u64,
    /// What the system has to have for the process, also when nobody has touched it. Windows has a limit for the sum of all
    /// processes.
    pub promised: u64,
}

/// Start and length of the pages next to each other that are marked, from marks for the pages from `start` on.
#[cfg(any(target_vendor = "apple", windows))]
fn runs(start: usize, page: usize, marks: impl Iterator<Item = bool>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, _) in marks.enumerate().filter(|(_, own)| *own) {
        let at = start + i * page;
        match out.last_mut() {
            Some((first, len)) if *first + *len == at => *len += page,
            _ => out.push((at, page)),
        }
    }
    out
}

/// Calls `see` for each page of some parts that this process has for itself, in order: with the number of the part and the
/// address. None when the system does not answer.
#[cfg(any(target_vendor = "apple", windows))]
pub(crate) fn own_pages(parts: &[(usize, usize)], mut see: impl FnMut(usize, usize)) -> Option<()> {
    for (n, &(start, len)) in parts.iter().enumerate() {
        for (at, len) in changed_pages(start, len)? {
            (at..at + len).step_by(crate::pages::page_size()).for_each(|page| see(n, page));
        }
    }
    Some(())
}

/// Bytes of the pages of some parts that this process has for itself. Zero when the system does not answer.
///
/// It touches none of them. An app can have gigabytes that the system only gives when somebody uses them, and another thread can take
/// a part away meanwhile.
pub fn own_bytes(parts: &[(usize, usize)]) -> u64 {
    #[cfg(windows)]
    {
        parts.iter().map(|&(start, len)| host::own_bytes(start, len)).sum()
    }
    #[cfg(not(any(windows, target_os = "wasi")))]
    {
        let mut pages = 0;
        own_pages(parts, |_, _| pages += 1).map_or(0, |()| pages * crate::pages::page_size() as u64)
    }
    #[cfg(target_os = "wasi")]
    {
        let _ = parts;
        0
    }
}

/// Parts, as start and length, in order. Those that touch or cover each other become one, so no byte is in two of them.
pub fn joined(mut parts: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    parts.sort_unstable();
    parts.dedup_by(|next, last| {
        let is_next = next.0 <= last.0 + last.1;
        if is_next {
            last.1 = last.1.max(next.0 + next.1 - last.0);
        }
        is_next
    });
    parts
}

struct Named {
    start: usize,
    end: usize,
    name: &'static str,
}

/// The allocator cannot give itself a name, because the list of names needs memory.
const HEAP: &str = "allocator";

static NAMES: Mutex<Vec<Named>> = Mutex::new(Vec::new());

/// Gives a range of addresses a name for [`parts`]. A later name for the same place wins.
pub fn name_range(start: *const u8, len: usize, name: &'static str) {
    let (start, end) = (start as usize, start as usize + len);
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    names.retain(|n| n.start < start || n.end > end);
    names.push(Named { start, end, name });
}

/// Takes the names of a range away. For memory that is unmapped.
pub fn forget_range(start: *const u8, len: usize) {
    let (start, end) = (start as usize, start as usize + len);
    NAMES.lock().unwrap_or_else(PoisonError::into_inner).retain(|n| n.start < start || n.end > end);
}

/// The memory of this process by purpose, the most dirty first.
pub fn parts() -> Vec<Part> {
    let mappings = host::mappings();
    let (start, end) = crate::heap::range();
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    let program = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    names.retain(|n| n.name != HEAP);
    names.push(Named { start, end, name: HEAP });
    // Windows names the disk of a mapped file in another way, so only the rest is compared.
    let program = if cfg!(windows) { program.split_once(':').map_or("", |p| p.1) } else { &program };
    let mut all: HashMap<String, Part> = HashMap::new();
    for m in &mappings {
        let part = all.entry(title(m, &names, program)).or_default();
        part.size += m.size as u64;
        part.resident += m.resident;
        part.dirty += m.dirty;
        part.promised += m.promised;
    }
    drop(names);
    let mut out: Vec<Part> = all.into_iter().map(|(name, part)| Part { name, ..part }).collect();
    out.retain(|p| p.resident > 0 || cfg!(windows) && p.promised > 0);
    out.sort_by(|a, b| (b.dirty, b.resident, &a.name).cmp(&(a.dirty, a.resident, &b.name)));
    out
}

fn title(m: &Mapping, names: &[Named], program: &str) -> String {
    let middle = m.start + m.size / 2;
    // The smallest range around the mapping says the most about it.
    let around = |n: &&Named| n.start <= middle && middle < n.end;
    // A name can also be for a small part of a mapping that the system has joined with its neighbours.
    let inside = |n: &&Named| m.start <= n.start && n.end <= m.start + m.size;
    let named = names.iter().rev().filter(around).min_by_key(|n| n.end - n.start);
    if let Some(n) = named.or_else(|| names.iter().rev().filter(inside).max_by_key(|n| n.end - n.start)) {
        return n.name.to_owned();
    }
    let kind = if m.code { "code of " } else { "" };
    match m.file.as_str() {
        "" => "without a name".to_owned(),
        file if !program.is_empty() && file.ends_with(program) => {
            if m.code { "program, code" } else { "program, data" }.to_owned()
        }
        file => format!("{kind}{}", file.rsplit(['/', '\\']).next().unwrap_or(file)),
    }
}

/// Parts, as start and length, without some pages, as start and end. Both are in order.
pub fn without(parts: Vec<(usize, usize)>, holes: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(parts.len() + holes.len());
    for (start, len) in parts {
        let (mut from, end) = (start, start + len);
        for &(low, high) in holes.iter().filter(|h| h.0 < end && h.1 > start) {
            if low > from {
                out.push((from, low - from));
            }
            from = from.max(high);
        }
        if from < end {
            out.push((from, end - from));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // In a browser nobody can tell which pages of a range were used.
    #[cfg(not(target_os = "wasi"))]
    #[test]
    fn named_memory_is_found() {
        const LEN: usize = 8 << 20;
        let p = crate::pages::reserve(LEN).unwrap();
        // SAFETY: the test owns the reservation.
        unsafe {
            assert!(crate::pages::commit(p, LEN));
            p.write_bytes(1, LEN / 2);
        }
        name_range(p, LEN, "a test");
        let parts = parts();
        let own = parts.iter().find(|p| p.name == "a test").expect("the name is in the list");
        assert!((LEN as u64 / 2..LEN as u64 * 3 / 4).contains(&own.dirty), "{own:?}");
        assert!(own.resident >= own.dirty, "{own:?}");
        forget_range(p, LEN);
        assert!(super::parts().iter().all(|p| p.name != "a test"));
        assert!(parts.iter().any(|p| p.name == "program, code"), "{parts:#?}");
    }

    #[test]
    fn no_byte_is_in_two_parts() {
        let parts = vec![(50, 10), (10, 20), (15, 5), (30, 5), (55, 20), (50, 10), (90, 1)];
        assert_eq!(joined(parts), [(10, 25), (50, 25), (90, 1)]);
        assert_eq!(joined(Vec::new()), []);
    }

    #[test]
    fn the_smallest_name_wins() {
        let names =
            [Named { start: 100, end: 900, name: "large" }, Named { start: 200, end: 300, name: "small" }];
        let at = |start, size| title(&Mapping { start, size, ..Mapping::default() }, &names, "x");
        assert_eq!((at(200, 100), at(400, 100)), ("small".to_owned(), "large".to_owned()));
        assert_eq!(at(1000, 10), "without a name");
        assert_eq!(at(0, 1000), "large");
        let file = Mapping { file: "/a/b.so".into(), code: true, ..Mapping::default() };
        assert_eq!(title(&file, &[], "x"), "code of b.so");
    }

    #[test]
    fn holes_cut_parts() {
        let parts = || vec![(10, 10), (30, 10)];
        assert_eq!(without(parts(), &[]), parts());
        assert_eq!(without(parts(), &[(0, 12), (11, 13), (15, 16), (19, 31)]), [(13, 2), (16, 3), (31, 9)]);
        assert_eq!(without(parts(), &[(10, 20), (25, 26), (39, 50)]), [(30, 9)]);
        assert_eq!(without(parts(), &[(0, 100)]), []);
    }
}
