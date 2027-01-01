//! System calls of 32-bit Arm: numbers as those of arm64 with the same meaning, and the calls whose structures differ in more
//! than the size of their numbers.

use bareapk_os::abi::*;
use bareapk_os::{Errno, Result, Stat, StatFs};

use super::x86_64::{DUP2, FORK, PAUSE, POLL, SELECT, VFORK};
use super::{Answer, Args, ok};
use crate::signal::Handler;
use crate::thread::Thread;
use crate::user;

/// A number of 64 bits from two registers.
const fn wide(low: u64, high: u64) -> u64 {
    low & 0xffff_ffff | high << 32
}

/// The number and the arguments of the same call on arm64. `None` for a call that [`own`] answers.
fn generic(t: &Thread, number: u32, a: Args) -> Option<(u32, Args)> {
    const HERE: u64 = AT_FDCWD as i64 as u64;
    let at = |n: u32, more: [u64; 3]| Some((n, [HERE, a[0], more[0], more[1], more[2], 0]));
    let same = |n: u32| Some((n, a));
    // The first argument is an address that the kernel does not read or write itself.
    let place = |n: u32| Some((n, [t.host(a[0]), a[1], a[2], a[3], a[4], a[5]]));
    match number {
        0 => same(128),
        1 => same(93),
        2 => same(FORK),
        190 => same(VFORK),
        3 => same(63),
        4 => same(64),
        5 => at(56, [a[1], a[2], 0]),
        6 => same(57),
        8 => at(56, [(O_CREAT | O_WRONLY | O_TRUNC) as u64, a[1], 0]),
        9 => Some((37, [HERE, a[0], HERE, a[1], 0, 0])),
        10 => at(35, [0, 0, 0]),
        11 => same(221),
        12 => same(49),
        14 => at(33, [a[1], a[2], 0]),
        15 => at(53, [a[1], 0, 0]),
        16 | 198 => at(54, [a[1], a[2], AT_SYMLINK_NOFOLLOW as u64]),
        20 => same(172),
        23 | 213 => same(146),
        24 | 199 => same(174),
        26 => same(117),
        29 => same(PAUSE),
        33 => at(48, [a[1], 0, 0]),
        36 => same(81),
        37 => same(129),
        38 => Some((276, [HERE, a[0], HERE, a[1], 0, 0])),
        39 => at(34, [a[1], 0, 0]),
        40 => at(35, [AT_REMOVEDIR as u64, 0, 0]),
        41 => same(23),
        42 => Some((59, [a[0], 0, 0, 0, 0, 0])),
        43 => same(153),
        45 => same(214),
        46 | 214 => same(144),
        47 | 200 => same(176),
        49 | 201 => same(175),
        50 | 202 => same(177),
        51 => same(89),
        54 => same(29),
        57 => same(154),
        60 => same(166),
        61 => same(51),
        63 => same(DUP2),
        64 => same(173),
        65 => Some((155, [0; 6])),
        66 => same(157),
        70 | 203 => same(145),
        71 | 204 => same(143),
        74 => same(161),
        75 => same(164),
        77 => same(165),
        78 => same(169),
        79 => same(170),
        80 | 205 => same(158),
        81 | 206 => same(159),
        83 => Some((36, [a[0], HERE, a[1], 0, 0, 0])),
        85 => at(78, [a[1], a[2], 0]),
        91 => place(215),
        92 => same(45),
        93 => same(46),
        94 => same(52),
        95 | 207 => same(55),
        96 => same(141),
        97 => same(140),
        103 => same(116),
        104 => same(103),
        105 => same(102),
        114 => same(260),
        118 => same(82),
        120 => same(220),
        122 => same(160),
        124 => same(171),
        125 => place(226),
        132 => same(155),
        133 => same(50),
        136 => same(92),
        138 => same(151),
        139 => same(152),
        142 => same(SELECT),
        143 => same(32),
        144 => place(227),
        145 => same(65),
        146 => same(66),
        147 => same(156),
        148 => same(83),
        150..=153 => same(number + 78),
        154..=157 => same([118, 121, 119, 120][number as usize - 154]),
        158 => same(124),
        159..=161 => same(number - 34),
        162 => same(101),
        163 => Some((216, [t.host(a[0]), a[1], a[2], a[3], t.host(a[4]), 0])),
        164 | 208 => same(147),
        165 | 209 => same(148),
        168 => same(POLL),
        170 | 210 => same(149),
        171 | 211 => same(150),
        172 => same(167),
        173 => same(139),
        175..=179 => same([135, 136, 137, 138, 133][number as usize - 175]),
        180 => Some((67, [a[0], a[1], a[2], wide(a[4], a[5]), 0, 0])),
        181 => Some((68, [a[0], a[1], a[2], wide(a[4], a[5]), 0, 0])),
        182 | 212 => at(54, [a[1], a[2], 0]),
        183 => same(17),
        184 => same(90),
        185 => same(91),
        186 => same(132),
        191 => same(163),
        192 => Some((222, [t.host(a[0]), a[1], a[2], a[3], a[4] as i32 as u64, a[5] << 12])),
        193 => Some((45, [a[0], wide(a[2], a[3]), 0, 0, 0, 0])),
        194 => Some((46, [a[0], wide(a[2], a[3]), 0, 0, 0, 0])),
        215 => same(151),
        216 => same(152),
        217 => same(61),
        219 => place(232),
        220 => place(233),
        224 => same(178),
        225 => Some((213, [a[0], wide(a[2], a[3]), a[4], 0, 0, 0])),
        226..=237 => same(number - 221),
        238 => same(130),
        239 => same(71),
        240 => same(98),
        241 => same(122),
        242 => same(123),
        248 => same(94),
        250 => Some((20, [0; 6])),
        251 => same(21),
        252 => Some((22, [a[0], a[1], a[2], a[3], 0, 0])),
        256 => same(96),
        257..=261 => same([107, 110, 108, 109, 111][number as usize - 257]),
        262..=265 => same(number - 150),
        268 => same(131),
        270 => Some((223, [a[0], wide(a[2], a[3]), wide(a[4], a[5]), a[1], 0, 0])),
        280 => same(95),
        281 => same(198),
        282 => same(200),
        283 => same(203),
        284 => same(201),
        285 => same(202),
        286 => same(204),
        287 => same(205),
        288 => same(199),
        289 => Some((206, [a[0], a[1], a[2], a[3], 0, 0])),
        290 => same(206),
        291 => Some((207, [a[0], a[1], a[2], a[3], 0, 0])),
        292 => same(207),
        293 => same(210),
        294 => same(208),
        295 => same(209),
        296 => same(211),
        297 => same(212),
        316 => Some((26, [0; 6])),
        317 => same(27),
        318 => same(28),
        322 => same(56),
        323 => same(34),
        324 => same(33),
        325 => same(54),
        328 => same(35),
        329 => Some((276, [a[0], a[1], a[2], a[3], 0, 0])),
        330..=337 => same([37, 36, 78, 53, 48, 72, 73, 97][number as usize - 330]),
        338 => same(99),
        339 => same(100),
        340 => same(76),
        341 => same(84),
        342 => same(77),
        343 => same(75),
        345 => same(168),
        346 => same(22),
        348 => same(88),
        349 => same(74),
        350 => same(85),
        351 => Some((19, [a[0], 0, 0, 0, 0, 0])),
        352 => Some((47, [a[0], a[1], wide(a[2], a[3]), wide(a[4], a[5]), 0, 0])),
        353..=360 => same([86, 87, 74, 19, 20, 24, 59, 26][number as usize - 353]),
        361 => Some((69, [a[0], a[1], a[2], wide(a[3], a[4]), 0, 0])),
        362 => Some((70, [a[0], a[1], a[2], wide(a[3], a[4]), 0, 0])),
        363 => same(240),
        364 => same(241),
        365 => same(243),
        366 => same(242),
        369 => same(261),
        373 => same(267),
        374 => same(269),
        375 => same(268),
        376 => same(270),
        377 => same(271),
        378 => same(272),
        382..=391 => same(number - 106),
        392 => Some((286, [a[0], a[1], a[2], wide(a[3], a[4]), a[5], 0])),
        393 => Some((287, [a[0], a[1], a[2], wide(a[3], a[4]), a[5], 0])),
        397 => same(291),
        424..=999 => same(number),
        _ => None,
    }
}

/// The number of a file, in 32 bits. The C library of 32-bit programs keeps no more, but `stat64` has 64. The linker compares
/// what it kept with what it reads, so a longer number never fits and it loads the same library again. File systems of Android
/// stay below 32 bits. NTFS has a counter in the upper ones, and that counter must still make a difference.
pub(super) fn file_number(ino: u64) -> u32 {
    match u32::try_from(ino) {
        Ok(short) => short,
        Err(_) => ((ino.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32).max(1),
    }
}

/// `struct stat64`.
fn stat_bytes(s: &Stat) -> [u8; 104] {
    let mut b = [0; 104];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &s.dev.to_le_bytes());
    put(12, &file_number(s.ino).to_le_bytes());
    put(16, &s.mode.to_le_bytes());
    put(20, &s.nlink.to_le_bytes());
    put(24, &s.uid.to_le_bytes());
    put(28, &s.gid.to_le_bytes());
    put(32, &s.rdev.to_le_bytes());
    put(48, &s.size.to_le_bytes());
    put(56, &(s.blksize as u32).to_le_bytes());
    put(64, &s.blocks.to_le_bytes());
    for (i, t) in [s.atime, s.mtime, s.ctime].iter().enumerate() {
        put(72 + 8 * i, &(t.sec as i32).to_le_bytes());
        put(76 + 8 * i, &(t.nsec as i32).to_le_bytes());
    }
    put(96, &u64::from(file_number(s.ino)).to_le_bytes());
    b
}

/// `struct statfs64`, without gaps.
fn statfs_bytes(s: &StatFs) -> [u8; 84] {
    let mut b = [0; 84];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &(s.kind as u32).to_le_bytes());
    put(4, &(s.bsize as u32).to_le_bytes());
    for (i, v) in [s.blocks, s.bfree, s.bavail, s.files, s.ffree].iter().enumerate() {
        put(8 + 8 * i, &v.to_le_bytes());
    }
    put(56, &(s.namemax as u32).to_le_bytes());
    put(60, &(s.bsize as u32).to_le_bytes());
    put(64, &(s.flags as u32 | 0x20).to_le_bytes());
    b
}

/// Calls that arm64 does not have, or that have other structures there.
fn own(t: &mut Thread, number: u32, a: Args) -> Result<Answer> {
    let os = t.os().clone();
    let (fd, i1) = (a[0] as i32, a[1] as i32);
    match number {
        19 => ok(os.lseek(fd, i1 as i64, a[2] as i32)),
        // The offset comes back through memory.
        140 => {
            let at = os.lseek(fd, wide(a[2], a[1]) as i64, a[4] as i32)?;
            ok(user::write(a[3], at))
        }
        195 => ok(user::write(a[1], stat_bytes(&os.fstatat(AT_FDCWD, user::text(a[0])?, 0)?))),
        196 => {
            let s = os.fstatat(AT_FDCWD, user::text(a[0])?, AT_SYMLINK_NOFOLLOW)?;
            ok(user::write(a[1], stat_bytes(&s)))
        }
        197 => ok(user::write(a[1], stat_bytes(&os.fstat(fd)?))),
        327 => ok(user::write(a[2], stat_bytes(&os.fstatat(fd, user::text(a[1])?, a[3] as i32)?))),
        // The size of the structure is an argument.
        266 | 267 if !matches!(a[1], 84 | 88) => Err(Errno::EINVAL),
        266 => ok(user::write(a[2], statfs_bytes(&os.statfs(user::text(a[0])?)?))),
        267 => ok(user::write(a[2], statfs_bytes(&os.fstatfs(fd)?))),
        55 | 221 => match i1 {
            // Locks with places of 32 bits. Those with 64 have the numbers and the form of arm64 with a distance of 7.
            F_GETLK | F_SETLK | F_SETLKW => {
                let [kind, start, len, pid]: [i32; 4] = user::read(a[2])?;
                let mut lock = [0u8; 32];
                lock[..4].copy_from_slice(&kind.to_le_bytes());
                lock[8..16].copy_from_slice(&(start as i64).to_le_bytes());
                lock[16..24].copy_from_slice(&(len as i64).to_le_bytes());
                lock[24..28].copy_from_slice(&pid.to_le_bytes());
                if let Some(b) = super::io::lock(&os, fd, i1, &lock)? {
                    let word = |i: usize| [b[i], b[i + 1], b[i + 2], b[i + 3]];
                    user::write(a[2], [word(0), word(8), word(16), word(24)])?;
                }
                Ok(0u64.into())
            }
            12..=14 => {
                if let Some(found) = super::io::lock(&os, fd, i1 - 7, &user::read(a[2])?)? {
                    user::write(a[2], found)?;
                }
                Ok(0u64.into())
            }
            _ => super::dispatch(t, 25, a),
        },
        67 => {
            // The old form, with a mask of 32 bits: function, mask, flags, restorer.
            let new = if a[1] == 0 {
                None
            } else {
                let [function, mask, flags, restorer]: [u32; 4] = user::read(a[1])?;
                Some([function, flags, restorer, mask].map(u64::from))
            };
            let old = super::threads::set_handler(t, fd, new)?;
            if a[2] != 0 {
                user::write(a[2], [old.function, old.mask, old.flags, old.restorer].map(|v| v as u32))?;
            }
            Ok(0u64.into())
        }
        174 => {
            // Function, flags, restorer, and a mask of 64 bits in two words.
            let new = if a[1] == 0 {
                None
            } else {
                let [function, flags, restorer, low, high]: [u32; 5] = user::read(a[1])?;
                Some([function.into(), flags.into(), restorer.into(), wide(low.into(), high.into())])
            };
            let old: Handler = super::threads::set_handler(t, fd, new)?;
            if a[2] != 0 {
                let words = [old.function, old.flags, old.restorer, old.mask, old.mask >> 32];
                user::write(a[2], words.map(|v| v as u32))?;
            }
            Ok(0u64.into())
        }
        119 => super::threads::leave_handler(t, false),
        116 => {
            let s = os.sysinfo();
            let mut v = [0u32; 16];
            // The sizes do not fit into 32 bits, so their unit is a page.
            let pages = |n: u64| (n / 4096) as u32;
            v[0] = s.uptime as u32;
            (0..3).for_each(|k| v[k + 1] = (s.loads[k] * 65536.0) as u32);
            (v[4], v[5], v[8], v[9]) =
                (pages(s.total_ram), pages(s.free_ram), pages(s.total_swap), pages(s.free_swap));
            (v[10], v[13]) = (s.procs as u32, 4096);
            ok(user::write(a[0], v))
        }
        187 => {
            if a[2] == 0 {
                return ok(os.sendfile(fd, i1, None, a[3] as usize));
            }
            let mut at = user::read::<i32>(a[2])? as i64;
            let r = os.sendfile(fd, i1, Some(&mut at), a[3] as usize);
            user::write(a[2], at as i32)?;
            ok(r)
        }
        // Private calls of the processor type: new code, and the thread register.
        0xf0002 => {
            let (from, to) = (t.host(a[0]), t.host(a[1]));
            t.process().code.engine.invalidate(from..to);
            Ok(0u64.into())
        }
        0xf0005 => {
            t.cpu.tpidr = a[0];
            Ok(0u64.into())
        }
        0xf0006 => Ok(t.cpu.tpidr.into()),
        _ => {
            t.process().note_missing(format!("system call {number} of 32-bit Arm"));
            Err(Errno::ENOSYS)
        }
    }
}

/// Runs a call. The number that arm64 has for it comes back, for the rules about calls that begin again.
pub(super) fn call(t: &mut Thread, number: u32, a: Args) -> (u32, Result<Answer>) {
    match generic(t, number, a) {
        Some((n, a)) => (n, super::dispatch(t, n, a)),
        None => (if matches!(number, 55 | 221) { 25 } else { 2000 + number }, own(t, number, a)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_one_number_in_32_bits() {
        let numbers = |ino| {
            let b = stat_bytes(&Stat { ino, ..Stat::default() });
            let short = u32::from_le_bytes(b[12..16].try_into().unwrap());
            (short, u64::from_le_bytes(b[96..104].try_into().unwrap()))
        };
        assert_eq!(numbers(0), (0, 0));
        assert_eq!(numbers(0xffff_ffff), (0xffff_ffff, 0xffff_ffff));
        // Neighbors on NTFS, and one place that was used twice.
        let long = [0x02be_0000_0008_3f60, 0x02be_0000_0008_3f61, 0x02bf_0000_0008_3f60, 1 << 32];
        for (i, &ino) in long.iter().enumerate() {
            let (short, whole) = numbers(ino);
            assert_eq!(u64::from(short), whole);
            assert_ne!(short, 0);
            assert!(long[..i].iter().all(|&other| numbers(other).0 != short));
        }
    }
}
