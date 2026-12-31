use super::Mapping;

pub fn mappings() -> Vec<Mapping> {
    let text = std::fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    let mut out: Vec<Mapping> = Vec::new();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        let (Some(first), Some(second)) = (words.next(), words.next()) else { continue };
        if let Some(name) = first.strip_suffix(':') {
            let (Some(last), Ok(kilobytes)) = (out.last_mut(), second.parse::<u64>()) else { continue };
            match name {
                "Rss" => last.resident = kilobytes << 10,
                "Private_Dirty" => last.dirty = kilobytes << 10,
                _ => {}
            }
            continue;
        }
        // `start-end permissions offset device inode   file`
        let hex = |s: &str| usize::from_str_radix(s, 16).ok();
        let Some((start, end)) = first.split_once('-').and_then(|(a, b)| Some((hex(a)?, hex(b)?))) else {
            continue;
        };
        let file = words.skip(3).collect::<Vec<_>>().join(" ");
        let file = file.trim_end_matches(" (deleted)").to_owned();
        let code = second.contains('x');
        let size = end - start;
        let is_own = second.contains('w') && second.ends_with('p');
        let promised = if is_own { size as u64 } else { 0 };
        out.push(Mapping { start, size, file, code, resident: 0, dirty: 0, promised });
    }
    out
}

/// Bits of an entry of `pagemap`: the page is in memory, it is on the disk, it belongs to a file, it was written.
const PRESENT: u64 = 1 << 63;
const SWAPPED: u64 = 1 << 62;
const OF_FILE: u64 = 1 << 61;
const WRITTEN: u64 = 1 << 55;

/// Calls `see` for each page of some parts that this process has for itself, in order: the number of the part, the address,
/// and whether somebody has written to the page since [`watch_writes`]. None when the system does not answer.
pub fn own_pages(parts: &[(usize, usize)], mut see: impl FnMut(usize, usize, bool)) -> Option<()> {
    use std::os::unix::fs::FileExt;
    let page = crate::pages::page_size();
    let map = std::fs::File::open("/proc/self/pagemap").ok()?;
    let mut entries = [0u8; 16 << 10];
    for (n, &(start, len)) in parts.iter().enumerate() {
        let end = start + len;
        let mut from = start;
        while from < end {
            let count = ((end - from) / page).min(entries.len() / 8);
            let some = &mut entries[..count * 8];
            map.read_exact_at(some, (from / page * 8) as u64).ok()?;
            for (i, entry) in some.as_chunks::<8>().0.iter().enumerate() {
                let entry = u64::from_ne_bytes(*entry);
                if entry & (PRESENT | SWAPPED) != 0 && entry & OF_FILE == 0 {
                    see(n, from + i * page, entry & WRITTEN != 0);
                }
            }
            from += count * page;
        }
    }
    Some(())
}

/// Lets the system note from now on which pages of this process are written. False when it cannot do that.
pub fn watch_writes() -> bool {
    static IS_KNOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let is_known = IS_KNOWN.get_or_init(|| {
        // Where the kernel keeps notes, a page that was written a moment ago has one.
        let page = crate::pages::page_size();
        let mut some = vec![0u8; 2 * page];
        std::hint::black_box(&mut some).fill(1);
        let first = (some.as_ptr() as usize).next_multiple_of(page);
        let mut is_noted = false;
        own_pages(&[(first, page)], |_, _, is_written| is_noted = is_written).is_some() && is_noted
    });
    *is_known && std::fs::write("/proc/self/clear_refs", "4").is_ok()
}

/// Start and length of the pages next to each other that a process has for itself.
pub fn changed_pages(start: usize, len: usize) -> Option<Vec<(usize, usize)>> {
    let page = crate::pages::page_size();
    let mut out: Vec<(usize, usize)> = Vec::new();
    own_pages(&[(start, len)], |_, at, _| match out.last_mut() {
        Some((first, len)) if *first + *len == at => *len += page,
        _ => out.push((at, page)),
    })?;
    Some(out)
}

/// Start and length of the private memory in a range that can be read and written, without code.
pub fn writable_parts(start: usize, len: usize) -> Vec<(usize, usize)> {
    let text = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let parts = text.lines().filter_map(|line| {
        let (range, rest) = line.split_once(' ')?;
        let (low, high) = range.split_once('-')?;
        let low = usize::from_str_radix(low, 16).ok()?.max(start);
        let high = usize::from_str_radix(high, 16).ok()?.min(start + len);
        (rest.starts_with("rw-p") && low < high).then(|| (low, high - low))
    });
    parts.collect()
}
