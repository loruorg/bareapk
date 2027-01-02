//! `mmap` with guest pages of 4 KB on hosts with other rules.

mod common;

use bareapk_os::abi::*;
use bareapk_os::{Errno, Os, OsConfig};
use common::{APP, session};

const RW: i32 = PROT_READ | PROT_WRITE;
const ANON: i32 = MAP_PRIVATE | MAP_ANONYMOUS;
const PAGE: usize = GUEST_PAGE;

unsafe fn bytes<'a>(at: usize, len: usize) -> &'a mut [u8] {
    // SAFETY: the tests pass ranges that they have mapped.
    unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) }
}

#[test]
fn anonymous_memory_in_pieces() {
    let s = session();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let at = s.mmap(0, 16 * PAGE, 0, ANON, -1, 0).unwrap();
        assert!(!s.memory().allows(at, 1, PROT_READ));
        s.mprotect(at + PAGE, 2 * PAGE, RW).unwrap();
        bytes(at + PAGE, 2 * PAGE).fill(1);
        // One page in the middle is replaced and is zero again. Its neighbour keeps its contents.
        assert_eq!(s.mmap(at + 2 * PAGE, PAGE, RW, ANON | MAP_FIXED, -1, 0).unwrap(), at + 2 * PAGE);
        assert_eq!(bytes(at + PAGE, 2 * PAGE).iter().map(|&b| b as usize).sum::<usize>(), PAGE);
        s.munmap(at + 2 * PAGE, PAGE).unwrap();
        assert!(s.memory().area(at + 2 * PAGE).is_none());
        assert_eq!(bytes(at + PAGE, PAGE)[17], 1);
        assert_eq!(s.mprotect(at, 16 * PAGE, RW), Err(Errno::ENOMEM));
        s.madvise(at + PAGE, PAGE, MADV_DONTNEED).unwrap();
        assert_eq!(bytes(at + PAGE, PAGE)[17], 0);
        s.munmap(at, 16 * PAGE).unwrap();
        assert!(s.memory().area(at).is_none());
        assert_eq!(s.mmap(1, PAGE, RW, ANON | MAP_FIXED, -1, 0), Err(Errno::EINVAL));
        assert_eq!(s.mmap(0, 0, RW, ANON, -1, 0), Err(Errno::EINVAL));
        let again = s.mmap(0, PAGE, RW, ANON, -1, 0).unwrap();
        assert_eq!(s.mmap(again, PAGE, RW, ANON | MAP_FIXED_NOREPLACE, -1, 0), Err(Errno::EEXIST));
    }
}

#[test]
fn private_files_as_a_linker_maps_them() {
    let s = session();
    let path = format!("{APP}/lib.so");
    let fd = s.open(&path, O_CREAT | O_RDWR, 0o600).unwrap();
    let text: Vec<u8> = (0..5 * PAGE + 100).map(|i| (i / PAGE) as u8 + 1).collect();
    s.write(fd, &text).unwrap();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let base = s.mmap(0, 12 * PAGE, 0, ANON, -1, 0).unwrap();
        // Segments at places that do not fit the pages or the granularity of every host.
        s.mmap(base, 2 * PAGE, PROT_READ, MAP_PRIVATE | MAP_FIXED, fd, 0).unwrap();
        s.mmap(base + 3 * PAGE, 2 * PAGE, RW, MAP_PRIVATE | MAP_FIXED, fd, 2 * PAGE as i64).unwrap();
        s.mmap(base + 6 * PAGE, 2 * PAGE, RW, MAP_PRIVATE | MAP_FIXED, fd, 4 * PAGE as i64).unwrap();
        s.mmap(base + 8 * PAGE, PAGE, RW, ANON | MAP_FIXED, -1, 0).unwrap();
        assert_eq!((bytes(base, 1)[0], bytes(base + PAGE, 1)[0]), (1, 2));
        assert_eq!((bytes(base + 3 * PAGE, 1)[0], bytes(base + 4 * PAGE + 5, 1)[0]), (3, 4));
        assert_eq!(bytes(base + 7 * PAGE, PAGE)[99..101], [6, 0]);
        bytes(base + 3 * PAGE, PAGE).fill(9);
        bytes(base + 8 * PAGE, PAGE).fill(8);
        s.mprotect(base + 3 * PAGE, PAGE, PROT_READ).unwrap();
        bytes(base + 4 * PAGE, PAGE).fill(7);
        assert_eq!(bytes(base + 3 * PAGE, 1)[0], 9);
        let mut b = [0; 1];
        s.pread(fd, &mut b, 2 * PAGE as i64).unwrap();
        assert_eq!(b, [3], "a private mapping never changes the file");
        let maps = s.memory().areas();
        let mine: Vec<_> =
            maps.iter().filter(|a| &*a.name == path.as_str()).map(|a| (a.start - base, a.offset)).collect();
        assert_eq!(mine.len(), 4);
        s.munmap(base, 12 * PAGE).unwrap();
    }
}

#[test]
fn files_at_any_page_offset() {
    let s = session();
    let fd = s.open(format!("{APP}/f"), O_CREAT | O_RDWR, 0o600).unwrap();
    let text: Vec<u8> = (0..40 * PAGE).map(|i| (i / PAGE) as u8).collect();
    s.write(fd, &text).unwrap();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        for page in [0, 1, 3, 17, 39] {
            let at = s.mmap(0, PAGE, PROT_READ, MAP_PRIVATE, fd, (page * PAGE) as i64).unwrap();
            assert_eq!(at % PAGE, 0);
            assert_eq!(bytes(at, PAGE)[4000], page as u8);
            s.munmap(at, PAGE).unwrap();
        }
        let at = s.mmap(0, 2 * PAGE, RW, MAP_SHARED, fd, 5 * PAGE as i64).unwrap();
        bytes(at, 2 * PAGE)[PAGE + 1] = 200;
        s.msync(at, 2 * PAGE, MS_SYNC).unwrap();
        let mut b = [0; 2];
        s.pread(fd, &mut b, 6 * PAGE as i64).unwrap();
        assert_eq!(b, [6, 200]);
        s.pwrite(fd, &[99], 5 * PAGE as i64).unwrap();
        assert_eq!(bytes(at, 1)[0], 99);
        s.munmap(at, 2 * PAGE).unwrap();
        let read = s.open(format!("{APP}/f"), O_RDONLY, 0).unwrap();
        assert_eq!(s.mmap(0, PAGE, RW, MAP_SHARED, read, 0), Err(Errno::EACCES));
        assert_eq!(s.mmap(0, PAGE, RW, MAP_PRIVATE, read, 100), Err(Errno::EINVAL));
        let (r, _w) = s.pipe2(0).unwrap();
        assert_eq!(s.mmap(0, PAGE, PROT_READ, MAP_PRIVATE, r, 0), Err(Errno::ENODEV));
    }
}

#[test]
fn shared_memory_has_one_content() {
    let s = session();
    let fd = s.memfd_create("m", MFD_ALLOW_SEALING).unwrap();
    s.ftruncate(fd, 3 * PAGE as i64).unwrap();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let a = s.mmap(0, 3 * PAGE, RW, MAP_SHARED, fd, 0).unwrap();
        let b = s.mmap(0, PAGE, PROT_READ, MAP_SHARED, fd, PAGE as i64).unwrap();
        bytes(a, 3 * PAGE)[PAGE + 3] = 42;
        assert_eq!(bytes(b, PAGE)[3], 42);
        let copy = s.dup(fd).unwrap();
        s.close(fd).unwrap();
        s.fcntl(copy, F_ADD_SEALS, (F_SEAL_WRITE | F_SEAL_SHRINK) as i64).unwrap();
        assert_eq!(s.fcntl(copy, F_GET_SEALS, 0).unwrap(), F_SEAL_WRITE | F_SEAL_SHRINK);
        assert_eq!(s.mmap(0, PAGE, RW, MAP_SHARED, copy, 0), Err(Errno::EPERM));
        assert_eq!(s.ftruncate(copy, 0), Err(Errno::EPERM));
        let ash = s.open("/dev/ashmem", O_RDWR, 0).unwrap();
        s.ioctl(ash, ASHMEM_SET_NAME, 0, &mut b"region\0".to_vec()).unwrap();
        assert_eq!(s.mmap(0, PAGE, RW, MAP_SHARED, ash, 0), Err(Errno::EINVAL));
        s.ioctl(ash, ASHMEM_SET_SIZE, 2 * PAGE, &mut []).unwrap();
        assert_eq!(s.ioctl(ash, ASHMEM_GET_SIZE, 0, &mut []).unwrap(), 2 * PAGE as i32);
        let at = s.mmap(0, 2 * PAGE, RW, MAP_SHARED, ash, 0).unwrap();
        bytes(at, 2 * PAGE).fill(5);
        s.ioctl(ash, ASHMEM_SET_PROT_MASK, PROT_READ as usize, &mut []).unwrap();
        // Programs learn from this what kind of memory it is.
        let [own, device] = [s.fstat(ash), s.stat("/dev/ashmem")].map(|stat| stat.unwrap());
        assert_eq!(
            (own.dev, own.ino, own.mode, own.rdev),
            (device.dev, device.ino, device.mode, device.rdev)
        );
        assert_eq!(s.mmap(0, PAGE, RW, MAP_SHARED, ash, 0), Err(Errno::EPERM));
    }
}

#[test]
fn remap_keeps_contents() {
    let s = session();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let at = s.mmap(0, 4 * PAGE, RW, ANON, -1, 0).unwrap();
        bytes(at, 4 * PAGE).fill(3);
        assert_eq!(s.mremap(at, 4 * PAGE, 2 * PAGE, 0, 0).unwrap(), at);
        assert_eq!(s.mremap(at, 2 * PAGE, 900 * PAGE, 0, 0), Err(Errno::ENOMEM));
        let new = s.mremap(at, 2 * PAGE, 900 * PAGE, MREMAP_MAYMOVE, 0).unwrap();
        assert_eq!(bytes(new, 900 * PAGE).iter().map(|&b| b as usize).sum::<usize>(), 6 * PAGE);
        s.memory().set_name(new, PAGE, "[anon:test]");
        assert_eq!(&*s.memory().area(new).unwrap().name, "[anon:test]");
        assert_eq!(&*s.memory().area(new + PAGE).unwrap().name, "");
    }
}

#[test]
fn a_huge_reservation_costs_nothing() {
    let s = session();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let size = 8usize << 30;
        let at = s.mmap(0, size, 0, ANON | MAP_NORESERVE, -1, 0).unwrap();
        s.mprotect(at + (4 << 30), 1 << 20, RW).unwrap();
        bytes(at + (4 << 30), 1 << 20).fill(1);
        s.munmap(at, size).unwrap();
    }
}

#[test]
fn files_in_memory_can_be_shared() {
    let s = session();
    let fd = s.open("/tmp/f", O_CREAT | O_RDWR, 0o600).unwrap();
    s.write(fd, &[1; 5000]).unwrap();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let at = s.mmap(0, 2 * PAGE, RW, MAP_SHARED, fd, 0).unwrap();
        bytes(at, 5000)[4500] = 7;
        let mut b = [0; 1];
        s.pread(fd, &mut b, 4500).unwrap();
        assert_eq!(b, [7]);
        s.pwrite(fd, &[8], 0).unwrap();
        assert_eq!(bytes(at, 1)[0], 8);
        assert_eq!(s.stat("/tmp/f").unwrap().size, 5000);
        s.ftruncate(fd, 10).unwrap();
        assert_eq!(s.fstat(fd).unwrap().size, 10);
    }
}

/// The lower half of an address is the address that a guest with 32 bits sees, also for memory that two mappings share.
#[test]
fn shared_memory_lies_where_small_guests_reach() {
    let mut config = OsConfig::default();
    config.uname.machine = "armv8l".into();
    let os = Os::new(config).unwrap();
    let fd = os.memfd_create("shared", MFD_CLOEXEC).unwrap();
    let len = 3 << 16;
    os.ftruncate(fd, len as i64).unwrap();
    let map = |len: usize, offset: i64| {
        // SAFETY: a new mapping changes nothing that exists.
        unsafe { os.mmap(0, len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, offset) }.unwrap()
    };
    for _ in 0..3 {
        // Of different size and from the middle, so that free places are cut and joined.
        let (one, two, part) = (map(len, 0), map(len, 0), map(0x3000, 0x1_1000));
        assert!([one, two, part].iter().all(|at| at >> 32 == one >> 32));
        // SAFETY: all three were mapped above, and nobody else uses them.
        unsafe {
            ((one + 0x1_2000) as *mut u32).write_volatile(0x1234_5678);
            assert_eq!(((two + 0x1_2000) as *const u32).read_volatile(), 0x1234_5678);
            assert_eq!(((part + 0x1000) as *const u32).read_volatile(), 0x1234_5678);
            ((one + 0x1_2000) as *mut u32).write_volatile(0);
            os.munmap(two, len).unwrap();
            os.munmap(one, len).unwrap();
            os.munmap(part, 0x3000).unwrap();
        }
    }
}

/// A compiler in the app writes jumps with 32 bits from one piece of its code to another.
#[test]
fn pieces_of_code_lie_near_each_other() {
    let s = session();
    const PIECE: usize = 16 * PAGE;
    // Room that nobody uses, so that the system must look for places far away.
    const FAR: usize = 3 << 30;
    let map = |len: usize, prot: i32, flags: i32| {
        // SAFETY: a new mapping changes nothing that exists.
        unsafe { s.mmap(0, len, prot, ANON | flags, -1, 0) }.unwrap()
    };
    let (mut pieces, mut others) = (Vec::new(), Vec::new());
    for n in 0..24u8 {
        others.push(map(FAR, PROT_NONE, MAP_NORESERVE));
        let at = map(PIECE, RW, MAP_32BIT);
        // SAFETY: the piece was mapped in the line before.
        unsafe { bytes(at, PIECE) }.fill(n);
        pieces.push(at);
    }
    let (first, last) = (pieces.iter().min().unwrap(), pieces.iter().max().unwrap());
    assert!(last + PIECE - first < 1 << 31, "{pieces:x?}");
    for (n, at) in pieces.iter().enumerate() {
        // SAFETY: nobody else uses the ranges of this test.
        unsafe {
            assert!(bytes(*at, PIECE).iter().all(|b| usize::from(*b) == n));
            s.munmap(*at, PIECE).unwrap();
            s.munmap(others[n], FAR).unwrap();
        }
    }
    // Free places are used again. Another test can have left some too.
    let again: Vec<usize> = pieces.iter().map(|_| map(PIECE, RW, MAP_32BIT)).collect();
    assert!(again.iter().any(|at| pieces.contains(at)), "{pieces:x?} {again:x?}");
    // SAFETY: as above.
    again.into_iter().for_each(|at| unsafe { s.munmap(at, PIECE) }.unwrap());
}

#[cfg(target_os = "linux")]
#[test]
fn memory_that_rests_is_packed() {
    let s = session();
    const LEN: usize = 1024 * PAGE;
    let value = |i: usize| if i / PAGE % 3 == 0 { 0 } else { (i / 5) as u8 };
    let fd = s.open(format!("{APP}/packed"), O_CREAT | O_RDWR, 0o600).unwrap();
    // SAFETY: every access is to pages that the test maps itself.
    unsafe {
        let at = s.mmap(0, LEN, RW, ANON, -1, 0).unwrap();
        let is_as_before = |from: usize, to: usize| {
            let same = |(i, b): (usize, &mut u8)| *b == value(from + i);
            assert!(bytes(at + from, to - from).iter_mut().enumerate().all(same), "{from} to {to}");
        };
        bytes(at, LEN).iter_mut().enumerate().for_each(|(i, b)| *b = value(i));
        // Neither a name nor a page that can only be read in the middle is a problem.
        s.memory().set_name(at, LEN / 2 + PAGE, "[anon:test]");
        s.mprotect(at + 100 * PAGE, PAGE, PROT_READ).unwrap();
        let (before, after) = s.memory().pack().unwrap();
        assert!(before > LEN / 2 && after < before / 4, "{before} bytes became {after}");
        is_as_before(0, LEN);
        // The host can write it to a file, and read the file into it.
        bytes(at, 1)[0] = value(0);
        s.memory().pack().unwrap();
        assert_eq!(s.write(fd, bytes(at, LEN)), Ok(LEN));
        s.memory().pack().unwrap();
        assert_eq!(s.pread(fd, bytes(at + LEN / 2, PAGE * 40), 0), Ok(PAGE * 40));
        assert!(bytes(at + LEN / 2, PAGE * 40).iter().enumerate().all(|(i, b)| *b == value(i)));
        assert_eq!(s.pread(fd, bytes(at + LEN / 2, PAGE * 40), (LEN / 2) as i64), Ok(PAGE * 40));
        is_as_before(0, LEN);
        // Changes of the mapping meet packed pages.
        s.memory().pack().unwrap();
        s.madvise(at + 200 * PAGE, 3 * PAGE, MADV_DONTNEED).unwrap();
        assert!(bytes(at + 200 * PAGE, 3 * PAGE).iter().all(|b| *b == 0));
        s.munmap(at + 300 * PAGE, 5 * PAGE).unwrap();
        assert_eq!(bareapk_os::fault::probe(at + 300 * PAGE, 1, false), Err(Errno::EFAULT));
        s.mprotect(at + 400 * PAGE, PAGE, PROT_READ).unwrap();
        assert_eq!(bareapk_os::fault::probe(at + 400 * PAGE, 1, true), Err(Errno::EFAULT));
        assert_eq!(s.mmap(at + 500 * PAGE, PAGE, RW, ANON | MAP_FIXED, -1, 0), Ok(at + 500 * PAGE));
        assert_eq!(bytes(at + 500 * PAGE, 1)[0], 0);
        for (from, to) in [(0, 200), (203, 300), (305, 500), (501, 1024)] {
            is_as_before(from * PAGE, to * PAGE);
        }
        s.memory().forget_packed();
        s.munmap(at, LEN).unwrap();
    }
}

/// A program can have one session after the other.
#[test]
fn memory_goes_with_the_last_user_of_a_process() {
    let s = session();
    let name = format!("goes-{}.so", std::process::id());
    let fd = s.open(&format!("{APP}/{name}"), O_CREAT | O_RDWR, 0o600).unwrap();
    s.write(fd, &[1; PAGE]).unwrap();
    // SAFETY: it is memory of its own, and nobody reads it after its process.
    unsafe { s.mmap(0, PAGE, PROT_READ, MAP_PRIVATE, fd, 0).unwrap() };
    // Only Linux tells a program what it has mapped.
    let is_mapped = || std::fs::read_to_string("/proc/self/maps").is_ok_and(|all| all.contains(&name));
    assert!(is_mapped() || cfg!(not(target_os = "linux")));
    drop(s);
    assert!(!is_mapped());
}
