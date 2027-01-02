//! Packed memory with threads that use it.

use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Once, RwLock};
use std::time::{Duration, Instant};

use super::*;

const LEN: usize = 4 << 20;

extern "C" fn handle(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    // SAFETY: the system passes a valid description.
    let address = unsafe { (*info).si_addr() } as usize;
    if on_fault(address).is_none() {
        // The instruction runs again and ends the process.
        // SAFETY: the call only changes what the signal does.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
}

/// Memory with numbers in each third part of 100 KB, and noise at the end.
fn area() -> *mut u8 {
    static HANDLER: Once = Once::new();
    HANDLER.call_once(|| {
        // SAFETY: the structure is plain data, and the function has the form that the flag asks for.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handle as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
            // macOS has the other one for memory that is there and closed.
            for signal in [libc::SIGSEGV, libc::SIGBUS] {
                assert_eq!(libc::sigaction(signal, &action, std::ptr::null_mut()), 0);
            }
        }
    });
    let p = crate::pages::reserve(LEN).unwrap();
    // SAFETY: the memory is new.
    unsafe {
        assert!(crate::pages::commit(p, LEN));
        // A session has small pages, too.
        #[cfg(target_os = "linux")]
        libc::madvise(p.cast(), LEN, libc::MADV_NOHUGEPAGE);
        let bytes = std::slice::from_raw_parts_mut(p, LEN);
        for part in bytes.chunks_mut(100_000).step_by(3) {
            part.iter_mut().enumerate().for_each(|(i, b)| *b = (i / 7) as u8);
        }
        bytes[LEN - 100_000..].copy_from_slice(&noise(100_000));
    }
    p
}

fn noise(len: usize) -> Vec<u8> {
    let mut seed = 1u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) as u8
    };
    (0..len).map(|_| next()).collect()
}

/// Whether a fault there is a mistake. Other tests change their memory at the same time, and then a fault can be late.
fn is_for_others(address: usize) -> bool {
    (0..1000).any(|_| on_fault(address).is_none())
}

fn all(parts: Vec<(usize, usize)>) -> Contents<'static> {
    Contents { parts, mapped: &[], dead: &[] }
}

fn sum(p: *const u8) -> u64 {
    // SAFETY: the area has this length and is open.
    let bytes = unsafe { std::slice::from_raw_parts(p, LEN) };
    bytes.iter().enumerate().map(|(i, b)| (i as u64 + 1) * u64::from(*b)).fold(0, u64::wrapping_add)
}

fn resident(p: *const u8) -> usize {
    let mut bytes = 0;
    map::own_pages(&[(p as usize, LEN)], |_, _| bytes += page_size()).unwrap();
    bytes
}

#[test]
fn pages_go_and_come_back() {
    let (p, cold) = (area(), Cold::new().unwrap());
    assert!(resident(p) < LEN * 2 / 3, "pages that nobody has touched are left out");
    let before = sum(p);
    let other = p as usize + (2 << 20);
    // `area` has written there. Some systems have large pages, and a piece beside it can be empty.
    let written = other + (330 << 10);
    for _ in 0..3 {
        // Pages that were only read are in the list, too.
        let pages = resident(p);
        let parts = vec![(p as usize, 1 << 20), (other, LEN - (2 << 20))];
        // SAFETY: nobody else knows the memory.
        let (from, to) = unsafe { cold.close(all(parts)) }.expect("it is worth it");
        assert!(cold.is_closed() && to < from / 4, "{from} bytes became {to}");
        assert!(resident(p) <= pages - from);
        // SAFETY: as above. It is closed already.
        assert!(unsafe { cold.close(all(Vec::new())) }.is_none());
        assert!(is_for_others(p as usize + (1 << 20)), "it lies between the parts");
        assert_eq!(on_fault(written), Some(Touch::Closed), "nobody should use it now");
        assert_eq!(on_fault(written), Some(Touch::Done), "a second thread with the same fault goes on");
        cold.open();
        assert!(!cold.is_closed() && !cold.packed().is_empty());
        assert_eq!(on_fault(p as usize), Some(Touch::Packed));
        assert_eq!(sum(p), before);
        assert_eq!(cold.packed(), [], "each piece was used");
        // SAFETY: the memory is open again.
        unsafe { p.write(p.read()) };
    }
    drop(cold);
    assert!(is_for_others(other));
}

/// Who lists the memory while a piece comes back can have it twice.
#[test]
fn memory_in_two_parts_is_packed_once() {
    let (p, cold) = (area(), Cold::new().unwrap());
    let before = sum(p);
    let place = (p as usize + 1).next_multiple_of(PIECE);
    // SAFETY: nobody else knows the memory.
    unsafe { cold.close(all(vec![(p as usize, LEN), (place, PIECE)])) }.expect("it is worth it");
    cold.open();
    assert_eq!(sum(p), before);
    let place = place as *mut u8;
    // SAFETY: the memory is open.
    unsafe {
        let new = !place.read();
        place.write(new);
        cold.bring_back(place as usize, 1);
        assert_eq!(place.read(), new, "older contents came back");
    }
    assert_eq!(cold.packed(), []);
}

#[test]
fn only_used_pieces_come_back() {
    let (p, cold) = (area(), Cold::new().unwrap());
    let before = sum(p);
    let parts = || all(vec![(p as usize, LEN)]);
    // SAFETY: nobody else knows the memory, and it is only used when it is open.
    unsafe {
        cold.close(parts()).unwrap();
        cold.open();
        let count = cold.packed().len();
        assert!(count > 15);
        let (from, to) = cold.squeeze();
        assert!(to <= from && from > 0, "{from} bytes became {to}");
        assert_eq!(cold.squeeze(), (0, 0), "once is enough");
        *p.add(10) ^= 1;
        assert_eq!(cold.packed().len(), count - 1);
        assert!(cold.close(parts()).is_none(), "one piece is not worth it");
        assert!(!cold.is_closed());
        // The system gets the memory itself, so nobody could answer its fault.
        cold.bring_back(p as usize + (320 << 10), 70 << 10);
        assert_eq!(cold.packed().len(), count - 3);
        let mut pipe = [0; 2];
        assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
        assert_eq!(libc::write(pipe[1], p.add(320 << 10).cast(), 4096), 4096);
        pipe.iter().for_each(|end| assert_eq!(libc::close(*end), 0));
        cold.forget();
        let (from, _) = cold.close(parts()).unwrap();
        assert!(from <= 3 * PIECE, "{from} bytes, but most were packed already");
        cold.open();
        *p.add(10) ^= 1;
    }
    assert_eq!(sum(p), before);
    // What is left comes back with the end.
    // SAFETY: as above.
    unsafe { cold.close(parts()) };
    drop(cold);
    assert_eq!(sum(p), before);
}

#[test]
fn threads_use_it_meanwhile() {
    use_it_meanwhile(area() as usize, &[]);
}

/// The same with memory that comes from a file. Each piece has pages that nobody has changed too.
#[test]
fn threads_use_a_file_meanwhile() {
    let (p, mapped) = area_of_file("use");
    use_it_meanwhile(p, &mapped);
}

fn area_of_file(name: &str) -> (usize, [Mapped; 1]) {
    let path = std::env::temp_dir().join(format!("bareapk-cold-{name}-{}", std::process::id()));
    // SAFETY: the area has this length.
    std::fs::write(&path, unsafe { std::slice::from_raw_parts(area(), LEN) }).unwrap();
    let file = Arc::new(std::fs::File::open(&path).unwrap());
    std::fs::remove_file(&path).unwrap();
    let p = crate::pages::new_from_file(&file, 0, LEN).unwrap();
    (p, [Mapped { file: Some(file), parts: vec![(p, LEN, 0)] }])
}

/// Two threads touch a piece of a file at once. The first brings it back, then the program is packed in steps, and only then
/// somebody looks at the fault of the second.
#[test]
fn a_late_fault_in_a_file_has_an_owner() {
    let ((p, mapped), other, cold) = (area_of_file("late"), area() as usize, Cold::new().unwrap());
    // SAFETY: nobody else knows the memory.
    unsafe {
        (p..p + LEN).step_by(4096).for_each(|at| *(at as *mut u8) ^= 1);
        let contents = || Contents { parts: vec![(p, LEN), (other, LEN)], mapped: &mapped, dead: &[] };
        cold.close(contents()).unwrap();
        cold.open();
        assert_eq!(on_fault(p), Some(Touch::Packed));
        *(other as *mut u8) ^= 1;
        cold.pack(&contents(), (0, usize::MAX), || true).unwrap();
        let is_packed =
            |at: usize| cold.packed().iter().any(|(start, len)| (*start..start + len).contains(&at));
        assert!(!is_packed(p) && is_packed(p + LEN / 2), "a file stays as it is");
    }
    for _ in 0..3 {
        assert_eq!(on_fault(p), Some(Touch::Done));
    }
}

fn use_it_meanwhile(p: usize, mapped: &[Mapped]) {
    let (cold, world) = (Cold::new().unwrap(), RwLock::new(false));
    const THREADS: usize = 4;
    std::thread::scope(|scope| {
        for n in 0..THREADS {
            let world = &world;
            scope.spawn(move || {
                // Each thread has some words in each page for itself, and knows what is there.
                let place = |i: usize| (p + i * 4096 + 2048 + n * 8) as *mut u64;
                let mut known = vec![0u64; LEN / 4096];
                // SAFETY: the words lie in the area, and no other thread uses them.
                known.iter_mut().enumerate().for_each(|(i, word)| *word = unsafe { place(i).read() });
                let mut hash = n as u64 + 1;
                loop {
                    let is_over = world.read().unwrap();
                    for _ in 0..50 {
                        hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23) ^ 5;
                        let i = hash as usize % known.len();
                        // SAFETY: as above, and nobody closes the memory while this thread has the lock.
                        unsafe {
                            assert_eq!(place(i).read(), known[i], "page {i}");
                            known[i] = hash >> 40;
                            place(i).write(known[i]);
                        }
                    }
                    if *is_over {
                        return;
                    }
                    drop(is_over);
                    std::thread::yield_now();
                }
            });
        }
        let mut closed = 0;
        for round in 0..300 {
            let guard = world.write().unwrap();
            let contents = Contents { parts: vec![(p, LEN)], mapped, dead: &[] };
            // SAFETY: no thread uses the memory while this one has the lock.
            closed += usize::from(unsafe { cold.close(contents) }.is_some());
            cold.open();
            drop(guard);
            match round % 10 {
                0 => cold.forget(),
                3 | 6 | 9 => _ = cold.squeeze(),
                _ => {}
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        *world.write().unwrap() = true;
        assert!(closed > 100, "{closed}");
    });
}

#[test]
fn threads_go_on_while_it_is_packed() {
    let (p, cold) = (area() as usize, Cold::new().unwrap());
    let (is_over, uses) = (AtomicBool::new(false), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for n in 0..3 {
            let is_over = &is_over;
            scope.spawn(move || {
                let place = |i: usize| (p + i * 4096 + 2048 + n * 8) as *mut u64;
                // SAFETY: the words lie in the area, and no other thread uses them.
                let mut known: Vec<u64> = (0..LEN / 4096).map(|i| unsafe { place(i).read() }).collect();
                let mut hash = n as u64 + 1;
                while !is_over.load(Relaxed) {
                    hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23) ^ 5;
                    let i = hash as usize % known.len();
                    // SAFETY: as above.
                    unsafe {
                        assert_eq!(place(i).read(), known[i], "page {i}");
                        known[i] = hash >> 40;
                        place(i).write(known[i]);
                    }
                    std::thread::sleep(Duration::from_micros(20));
                }
            });
        }
        // The system reads some of it.
        scope.spawn(|| {
            let (mut pipe, mut out, start) = ([0; 2], [0u8; 1024], p + (1 << 20));
            // SAFETY: the calls get valid memory, and the first KB of each page does not change.
            unsafe {
                assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
                let before = std::slice::from_raw_parts(start as *const u8, 1024).to_vec();
                while !is_over.load(Relaxed) {
                    uses.fetch_add(1, SeqCst);
                    fence(SeqCst);
                    bring_back(start, 1024);
                    assert_eq!(libc::write(pipe[1], start as *const _, 1024), 1024);
                    uses.fetch_sub(1, Release);
                    assert_eq!(libc::read(pipe[0], out.as_mut_ptr().cast(), 1024), 1024);
                    assert!(out == before[..]);
                    std::thread::yield_now();
                }
                pipe.iter().for_each(|end| assert_eq!(libc::close(*end), 0));
            }
        });
        // On a busy computer the thread with the calls can stand still in the middle of one, and nothing is packed meanwhile. So
        // this goes on until enough is packed.
        let (start, mut packed, mut round) = (Instant::now(), 0, 0);
        while (round < 300 || packed <= LEN / 2) && start.elapsed() < Duration::from_secs(60) {
            round += 1;
            let contents = all(vec![(p, LEN)]);
            for place in changed_places(&contents.parts) {
                // SAFETY: the one thread that gives the memory to the system says so.
                let sizes = unsafe { cold.pack(&contents, place, || uses.load(SeqCst) == 0) };
                packed += sizes.map_or(0, |(before, after)| before - after);
            }
            match round % 5 {
                0 => cold.forget(),
                2 => _ = cold.squeeze(),
                4 => cold.let_go(p + (2 << 20) + 4096, 1 << 20),
                _ => {}
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        is_over.store(true, Relaxed);
        assert!(packed > LEN / 2, "{packed} bytes in {round} rounds");
    });
}

#[test]
fn what_its_owner_takes_is_no_part_any_more() {
    let (p, cold) = (area() as usize, Cold::new().unwrap());
    let before = sum(p as *const u8);
    // SAFETY: nobody else knows the memory.
    unsafe { cold.pack(&all(vec![(p, LEN)]), (0, usize::MAX), || true) }.unwrap();
    assert_eq!(on_fault(p), Some(Touch::Packed));
    assert_eq!(on_fault(p), Some(Touch::Done));
    let count = cold.packed().len();
    cold.let_go(p, PIECE + 4096);
    assert_eq!(cold.packed().len(), count - 1);
    assert!(is_for_others(p) && is_for_others(p + PIECE));
    assert_eq!(on_fault(p + PIECE + 4096), Some(Touch::Done));
    assert_eq!(sum(p as *const u8), before);
}

#[test]
fn unchanged_pages_of_a_file_go_too() {
    let path = std::env::temp_dir().join(format!("bareapk-cold-{}", std::process::id()));
    // Half of it is noise.
    let mut bytes = noise(LEN);
    bytes.iter_mut().enumerate().filter(|(i, _)| i % 8 >= 4).for_each(|(_, b)| *b = 0);
    std::fs::write(&path, &bytes).unwrap();
    let file = std::fs::File::open(&path).unwrap();
    area();
    // SAFETY: nobody changes the file, and nobody else knows the mapping.
    unsafe {
        use std::os::fd::AsRawFd;
        let (access, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE);
        let p = libc::mmap(std::ptr::null_mut(), LEN, access, flags, file.as_raw_fd(), 0).cast::<u8>();
        std::ptr::write_bytes(p, 7, 1 << 20);
        // One byte of each page changes, all of one page, and one page becomes empty.
        (0..LEN).step_by(4096).for_each(|at| *p.add(at + at / 4096) ^= 0x55);
        (0..4096).for_each(|i| *p.add((3 << 20) + i) = (i / 9) as u8);
        std::ptr::write_bytes(p.add(2 << 20), 0, 4096);
        let (before, parts) = (sum(p), vec![(p as usize, LEN)]);
        release_unchanged(&parts);
        assert_eq!(sum(p), before);
        let cold = Cold::new().unwrap();
        // The file is mapped in two parts, and the last page is not whole.
        let half = LEN / 2;
        let places = || vec![(p as usize, half, 0), (p as usize + half, half - 100, half as u64)];
        let close = |file: Option<std::fs::File>| {
            let comes_alone = file.is_some();
            let mapped = [Mapped { file: file.map(Arc::new), parts: places() }];
            let sizes = cold.close(Contents { parts: parts.clone(), mapped: &mapped, dead: &[] });
            cold.open();
            // Without the file, nobody can make a piece elsewhere.
            assert_eq!(!cold.packed().is_empty(), comes_alone);
            let count = cold.packed().len();
            p.add(LEN / 4).read_volatile();
            assert_eq!(cold.packed().len(), count - usize::from(comes_alone), "one use brings one piece");
            assert_eq!(sum(p), before);
            assert_eq!(cold.packed(), [], "each piece was used");
            sizes.unwrap().1
        };
        // Where a change goes only with a new mapping of the file, the pages stay without one.
        let whole = if access::DROPS_CHANGES { close(None) } else { LEN };
        let less = close(Some(file));
        assert!(less < whole / 4, "{less} and {whole} bytes");
        assert_eq!((*p, *p.add(LEN - 1)), (7 ^ 0x55, bytes[LEN - 1]));
        libc::munmap(p.cast(), LEN);
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn gaps_lie_between_pages() {
    assert_eq!(gaps((10, 30), &[]), [(10, 30)]);
    assert_eq!(gaps((10, 30), &[(10, 5), (20, 10)]), [(15, 5), (30, 10)]);
    assert_eq!(gaps((10, 30), &[(12, 28)]), [(10, 2)]);
    assert_eq!(within(&[(1, 2), (10, 5), (39, 1), (40, 2)], (10, 30)), [(10, 5), (39, 1)]);
}

#[test]
fn dead_bytes_become_zeros() {
    let (p, cold) = (area(), Cold::new().unwrap());
    let dead = [(p as usize + 100, 5000), (p as usize + 6000, 100), (p as usize + (1 << 20) - 8, 70_000)];
    // SAFETY: nobody else knows the memory.
    let bytes = unsafe { std::slice::from_raw_parts_mut(p, LEN) };
    let mut wanted = bytes.to_vec();
    for (start, len) in dead {
        bytes[start - p as usize..][..len].fill(9);
        wanted[start - p as usize..][..len].fill(0);
    }
    let contents = Contents { parts: vec![(p as usize, LEN)], mapped: &[], dead: &dead };
    // SAFETY: as above.
    unsafe { cold.close(contents) }.unwrap();
    cold.open();
    assert!(*bytes == wanted[..]);
}

#[test]
fn little_memory_stays() {
    let (p, cold) = (area(), Cold::new().unwrap());
    let before = sum(p);
    // SAFETY: nobody else knows the memory.
    assert!(unsafe { cold.close(all(vec![(p as usize, 128 << 10)])) }.is_none());
    assert!(!cold.is_closed());
    assert_eq!(sum(p), before);
    // SAFETY: as above. The rest comes back when its owner goes away.
    assert!(unsafe { cold.close(all(vec![(p as usize, LEN)])) }.is_some());
    drop(cold);
    assert!(is_for_others(p as usize));
    assert_eq!(sum(p), before);
}
