//! Numbers of system calls on x86-64, as those of arm64 with the same meaning.

use bareapk_os::abi::{AT_FDCWD, AT_REMOVEDIR, AT_SYMLINK_NOFOLLOW, O_CREAT, O_TRUNC, O_WRONLY};

use super::Args;

/// Calls that arm64 does not have. They get numbers of their own, behind all numbers of the kernel.
pub const POLL: u32 = 1000;
pub const SELECT: u32 = 1001;
pub const DUP2: u32 = 1002;
pub const ARCH_PRCTL: u32 = 1003;
pub const TIME: u32 = 1004;
pub const PAUSE: u32 = 1005;
pub const FORK: u32 = 1006;
pub const VFORK: u32 = 1007;

/// `O_DIRECT`, `O_LARGEFILE`, `O_DIRECTORY` and `O_NOFOLLOW` have other values than on Arm.
fn open_flags(v: u64) -> u64 {
    const PAIRS: [(u64, u64); 4] =
        [(0o40000, 0o200000), (0o100000, 0o400000), (0o200000, 0o40000), (0o400000, 0o100000)];
    let kept = v & !0o740000;
    PAIRS.iter().filter(|(x86, _)| v & x86 != 0).fold(kept, |f, (_, arm)| f | arm)
}

/// The other direction, for `F_GETFL`.
pub fn open_flags_back(v: u64) -> u64 {
    const PAIRS: [(u64, u64); 4] =
        [(0o200000, 0o40000), (0o400000, 0o100000), (0o40000, 0o200000), (0o100000, 0o400000)];
    let kept = v & !0o740000;
    PAIRS.iter().filter(|(arm, _)| v & arm != 0).fold(kept, |f, (_, x86)| f | x86)
}

/// The number and the arguments of the same call on arm64. An unknown number gets one that no call has.
pub fn generic(number: u32, a: Args) -> (u32, Args) {
    const HERE: u64 = AT_FDCWD as i64 as u64;
    // Calls with a path become those with a folder.
    let at = |n: u32, more: [u64; 3]| (n, [HERE, a[0], more[0], more[1], more[2], 0]);
    let same = |n: u32| (n, a);
    match number {
        0 => same(63),
        1 => same(64),
        2 => at(56, [open_flags(a[1]), a[2], 0]),
        3 => same(57),
        4 => at(79, [a[1], 0, 0]),
        5 => same(80),
        6 => at(79, [a[1], AT_SYMLINK_NOFOLLOW as u64, 0]),
        7 => same(POLL),
        8 => same(62),
        9 => same(222),
        10 => same(226),
        11 => same(215),
        12 => same(214),
        13 => same(134),
        14 => same(135),
        15 => same(139),
        16 => same(29),
        17..=20 => same([67, 68, 65, 66][number as usize - 17]),
        21 => at(48, [a[1], 0, 0]),
        22 => (59, [a[0], 0, 0, 0, 0, 0]),
        23 => same(SELECT),
        24 => same(124),
        25..=28 => same([216, 227, 232, 233][number as usize - 25]),
        32 => same(23),
        33 => same(DUP2),
        34 => same(PAUSE),
        35 => same(101),
        36 => same(102),
        38 => same(103),
        39 => same(172),
        40 => same(71),
        41 => same(198),
        42 => same(203),
        43 => same(202),
        44..=55 => same([206, 207, 211, 212, 210, 200, 201, 204, 205, 199, 208, 209][number as usize - 44]),
        // The place for the number of the child and the thread register have changed places.
        56 => (220, [a[0], a[1], a[2], a[4], a[3], a[5]]),
        57 => same(FORK),
        58 => same(VFORK),
        59 => same(221),
        60 => same(93),
        61 => same(260),
        62 => same(129),
        63 => same(160),
        72 => same(25),
        73 => same(32),
        74 => same(82),
        75 => same(83),
        76 => same(45),
        77 => same(46),
        79 => same(17),
        80 => same(49),
        81 => same(50),
        82 => (276, [HERE, a[0], HERE, a[1], 0, 0]),
        83 => at(34, [a[1], 0, 0]),
        84 => at(35, [AT_REMOVEDIR as u64, 0, 0]),
        85 => at(56, [(O_CREAT | O_WRONLY | O_TRUNC) as u64, a[1], 0]),
        86 => (37, [HERE, a[0], HERE, a[1], 0, 0]),
        87 => at(35, [0, 0, 0]),
        88 => (36, [a[0], HERE, a[1], 0, 0, 0]),
        89 => at(78, [a[1], a[2], 0]),
        90 => at(53, [a[1], 0, 0]),
        91 => same(52),
        92 => at(54, [a[1], a[2], 0]),
        93 => same(55),
        94 => at(54, [a[1], a[2], AT_SYMLINK_NOFOLLOW as u64]),
        95 => same(166),
        96..=102 => same([169, 163, 165, 179, 153, 117, 174][number as usize - 96]),
        104 => same(176),
        105 => same(146),
        106 => same(144),
        107 => same(175),
        108 => same(177),
        109 => same(154),
        110 => same(173),
        111 => (155, [0; 6]),
        112 => same(157),
        113 => same(145),
        114 => same(143),
        115 => same(158),
        116 => same(159),
        117..=121 => same([147, 148, 149, 150, 155][number as usize - 117]),
        124 => same(156),
        125 => same(90),
        126 => same(91),
        127..=131 => same([136, 137, 138, 133, 132][number as usize - 127]),
        135 => same(92),
        137 => same(43),
        138 => same(44),
        140..=152 => {
            same([141, 140, 118, 121, 119, 120, 125, 126, 127, 228, 229, 230, 231][number as usize - 140])
        }
        157 => same(167),
        158 => same(ARCH_PRCTL),
        160 => same(164),
        161 => same(51),
        162 => same(81),
        186 => same(178),
        187 => same(213),
        188..=199 => same(number - 183),
        200 => same(130),
        201 => same(TIME),
        202 => same(98),
        203 => same(122),
        204 => same(123),
        213 => (20, [0; 6]),
        217 => same(61),
        218 => same(96),
        221 => same(223),
        222..=226 => same([107, 110, 108, 109, 111][number as usize - 222]),
        227..=230 => same(number - 115),
        231 => same(94),
        232 => (22, [a[0], a[1], a[2], a[3], 0, 0]),
        233 => same(21),
        234 => same(131),
        247 => same(95),
        253 => (26, [0; 6]),
        254 => same(27),
        255 => same(28),
        257 => (56, [a[0], a[1], open_flags(a[2]), a[3], 0, 0]),
        258..=260 => same([34, 33, 54][number as usize - 258]),
        262 => same(79),
        263 => same(35),
        264 => (276, [a[0], a[1], a[2], a[3], 0, 0]),
        265..=274 => same([37, 36, 78, 53, 48, 72, 73, 97, 99, 100][number as usize - 265]),
        275 => same(76),
        276 => same(77),
        277 => same(84),
        278 => same(75),
        280 => same(88),
        281 => same(22),
        282 => same(74),
        283 => same(85),
        284 => (19, [a[0], 0, 0, 0, 0, 0]),
        285..=294 => same([47, 86, 87, 242, 74, 19, 20, 24, 59, 26][number as usize - 285]),
        295 => same(69),
        296 => same(70),
        297 => same(240),
        298 => same(241),
        299 => same(243),
        302 => same(261),
        306 => same(267),
        307 => same(269),
        308 => same(268),
        309 => same(168),
        310 => same(270),
        311 => same(271),
        316 => same(276),
        317 => same(277),
        318 => same(278),
        319 => same(279),
        321 => same(280),
        322 => same(281),
        323 => same(282),
        324 => same(283),
        325 => same(284),
        326 => same(285),
        327 => same(286),
        328 => same(287),
        332 => same(291),
        // The newest calls have one number on all processors.
        424..=999 => same(number),
        _ => (2000 + number, a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_calls_become_those_with_a_folder() {
        // `open("x", O_DIRECTORY | O_CLOEXEC)`.
        assert_eq!(generic(2, [7, 0o2200000, 0, 0, 0, 0]).1[2], 0o2040000);
        assert_eq!(generic(56, [1, 2, 3, 4, 5, 6]), (220, [1, 2, 3, 5, 4, 6]));
        assert_eq!((generic(199, [0; 6]).0, generic(228, [0; 6]).0, generic(335, [0; 6]).0), (16, 113, 2335));
        for f in [0, 0o40000, 0o100000, 0o200000, 0o400000, 0o2644101] {
            assert_eq!(open_flags_back(open_flags(f)), f);
        }
    }
}
