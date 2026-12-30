//! What packing the cold pages of a process could save: `cold PID SECONDS`. Linux only.
//!
//! It asks the kernel which changed pages nobody touches for some seconds, and packs copies of them.

fn main() {
    #[cfg(target_os = "linux")]
    linux::main();
    #[cfg(not(target_os = "linux"))]
    eprintln!("only Linux says which pages of another process were used");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::FileExt;
    use std::time::Instant;

    const PAGE: usize = 4096;
    /// Bits of `/proc/PID/pagemap`.
    const PRESENT: u64 = 1 << 63;
    const FROM_FILE: u64 = 1 << 61;

    pub fn main() {
        let mut arguments = std::env::args().skip(1);
        let pid = arguments.next().expect("usage: cold PID SECONDS");
        let seconds: u64 = arguments.next().and_then(|s| s.parse().ok()).unwrap_or(5);
        let file = |name: &str| format!("/proc/{pid}/{name}");
        // 1 clears the marks that say which pages were used.
        fs::write(file("clear_refs"), "1").expect("the process belongs to this user");
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        let smaps = fs::read_to_string(file("smaps")).unwrap();
        let (memory, map) = (fs::File::open(file("mem")).unwrap(), fs::File::open(file("pagemap")).unwrap());
        let (mut used, mut changed, mut pages) = (0u64, 0u64, Vec::new());
        let mut range = (0usize, 0usize);
        for line in smaps.lines() {
            let mut words = line.split_ascii_whitespace();
            let first = words.next().unwrap_or("");
            let kilobytes =
                || line.split_ascii_whitespace().nth(1).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
            match first {
                "Referenced:" => used += kilobytes(),
                "Private_Dirty:" if kilobytes() > 0 => {
                    changed += kilobytes();
                    let count = (range.1 - range.0) / PAGE;
                    let mut bits = vec![0u8; count * 8];
                    map.read_exact_at(&mut bits, (range.0 / PAGE * 8) as u64).unwrap();
                    for (i, bits) in bits.chunks(8).enumerate() {
                        let bits = u64::from_le_bytes(bits.try_into().unwrap());
                        if bits & PRESENT != 0 && bits & FROM_FILE == 0 {
                            pages.push(range.0 + i * PAGE);
                        }
                    }
                }
                _ => {
                    if let Some((a, b)) = first.split_once('-')
                        && let (Ok(a), Ok(b)) = (usize::from_str_radix(a, 16), usize::from_str_radix(b, 16))
                    {
                        range = (a, b);
                    }
                }
            }
        }
        println!("changed {changed} KB in {} pages, all pages used in {seconds} s: {used} KB", pages.len());
        for unit in [1usize, 4, 16] {
            let (mut before, mut after, mut zero, start) = (0usize, 0usize, 0usize, Instant::now());
            let mut unpacking = std::time::Duration::ZERO;
            let mut at = 0;
            while at < pages.len() {
                // Pages next to each other are packed together.
                let run =
                    (1..unit).take_while(|n| pages.get(at + n) == Some(&(pages[at] + n * PAGE))).count() + 1;
                let mut bytes = vec![0u8; run * PAGE];
                if memory.read_exact_at(&mut bytes, pages[at] as u64).is_ok() {
                    let mut out = Vec::new();
                    let small = bareapk_mem::pack(&bytes, &mut out, bytes.len() * 3 / 4);
                    zero += if bytes.iter().all(|b| *b == 0) { bytes.len() } else { 0 };
                    before += bytes.len();
                    after += if small { out.len() } else { bytes.len() };
                    let back = Instant::now();
                    assert!(!small || bareapk_mem::unpack(&out, &mut bytes), "packed bytes come back");
                    unpacking += back.elapsed();
                }
                at += run;
            }
            let time = (start.elapsed() - unpacking).as_secs_f64();
            println!(
                "units of {:2} KB: {} KB become {} KB, {} KB are zeros, {:.0} MB/s, back {:.0} MB/s",
                unit * 4,
                before / 1024,
                after / 1024,
                zero / 1024,
                before as f64 / 1e6 / time,
                before as f64 / 1e6 / unpacking.as_secs_f64()
            );
        }
    }
}
