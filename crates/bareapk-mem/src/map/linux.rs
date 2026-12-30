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
        out.push(Mapping { start, size: end - start, file, code, resident: 0, dirty: 0 });
    }
    out
}
