//! Constants for vector code. They lie at the start of the code memory, near everything that uses them.

macro_rules! consts {
    ($($(#[$doc:meta])* $name:ident = $value:expr;)*) => {
        /// Addresses of the constants.
        #[derive(Clone, Copy, Default)]
        pub struct Consts {
            $($(#[$doc])* pub $name: u64,)*
            /// 256 entries of 2 bytes: the byte of `lahf` after a comparison of floating point numbers, to the form in which
            /// flags are kept.
            pub fp_flags: u64,
        }

        impl Consts {
            /// The constants for the address `at`, and their bytes.
            pub fn new(at: u64) -> (Consts, Vec<u8>) {
                let (mut c, mut bytes) = (Consts::default(), vec![]);
                $(
                    let v: [u8; 16] = $value;
                    c.$name = at + bytes.len() as u64;
                    bytes.extend(v);
                )*
                c.fp_flags = at + bytes.len() as u64;
                for i in 0..256usize {
                    let (zero, parity, carry) = (i >> 6 & 1 != 0, i >> 2 & 1 != 0, i & 1 != 0);
                    // Unordered: C and V. Equal: Z and C. Less: N. Greater: C.
                    let (n, z, c, v) = match (parity, zero, carry) {
                        (true, ..) => (false, false, true, true),
                        (_, true, _) => (false, true, true, false),
                        (.., true) => (true, false, false, false),
                        _ => (false, false, true, false),
                    };
                    let word = (n as u16) << 15 | (z as u16) << 14 | (c as u16) << 8 | v as u16;
                    bytes.extend(word.to_le_bytes());
                }
                (c, bytes)
            }
        }
    };
}

const fn d4(v: u32) -> [u8; 16] {
    let b = v.to_le_bytes();
    let mut r = [0; 16];
    let mut i = 0;
    while i < 16 {
        r[i] = b[i % 4];
        i += 1;
    }
    r
}

const fn q2(v: u64) -> [u8; 16] {
    let b = v.to_le_bytes();
    let mut r = [0; 16];
    let mut i = 0;
    while i < 16 {
        r[i] = b[i % 8];
        i += 1;
    }
    r
}

const fn b16(v: u8) -> [u8; 16] {
    [v; 16]
}

const fn thirds(rest: usize) -> [u8; 16] {
    let mut r = [0; 16];
    let mut i = rest;
    while i < 16 {
        r[i] = 0xff;
        i += 3;
    }
    r
}

/// Takes lane `3 * i + member` of a row, whose count starts again at its end, to lane `i`. `width` is that of a lane.
const fn take_third(member: usize, width: usize) -> [u8; 16] {
    let mut r = [0; 16];
    let mut i = 0;
    while i < 16 {
        r[i] = ((3 * (i / width) + member) * width % 16 + i % width) as u8;
        i += 1;
    }
    r
}

/// The other way.
const fn give_third(member: usize, width: usize) -> [u8; 16] {
    let take = take_third(member, width);
    let mut r = [0; 16];
    let mut i = 0;
    while i < 16 {
        r[take[i] as usize] = i as u8;
        i += 1;
    }
    r
}

consts! {
    abs_s = d4(0x7fff_ffff);
    abs_d = q2(0x7fff_ffff_ffff_ffff);
    sign_s = d4(0x8000_0000);
    sign_d = q2(1 << 63);
    point5_s = d4(0x3f00_0000);
    point5_d = q2(0x3fe0_0000_0000_0000);
    two31_s = d4(0x4f00_0000);
    two31_d = q2(0x41e0_0000_0000_0000);
    two63_s = d4(0x5f00_0000);
    two63_d = q2(0x43e0_0000_0000_0000);
    two16_s = d4(0x4780_0000);
    low_nibbles = b16(0x0f);
    bits_of_nibble = [0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4];
    /// Bits of a nibble in reverse order, for the low and the high half of a byte.
    reversed_low = [0, 0x80, 0x40, 0xc0, 0x20, 0xa0, 0x60, 0xe0, 0x10, 0x90, 0x50, 0xd0, 0x30, 0xb0, 0x70, 0xf0];
    reversed_high = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];
    /// Added with saturation, it sets the highest bit of all indexes above 15.
    table_limit = b16(0x70);
    rev16_b = [1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14];
    rev32_b = [3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12];
    rev32_h = [2, 3, 0, 1, 6, 7, 4, 5, 10, 11, 8, 9, 14, 15, 12, 13];
    rev64_b = [7, 6, 5, 4, 3, 2, 1, 0, 15, 14, 13, 12, 11, 10, 9, 8];
    rev64_h = [6, 7, 4, 5, 2, 3, 0, 1, 14, 15, 12, 13, 10, 11, 8, 9];
    /// The even bytes, words and double words to the front.
    even_b = [0, 2, 4, 6, 8, 10, 12, 14, 0, 2, 4, 6, 8, 10, 12, 14];
    even_h = [0, 1, 4, 5, 8, 9, 12, 13, 0, 1, 4, 5, 8, 9, 12, 13];
    odd_b = [1, 3, 5, 7, 9, 11, 13, 15, 1, 3, 5, 7, 9, 11, 13, 15];
    odd_h = [2, 3, 6, 7, 10, 11, 14, 15, 2, 3, 6, 7, 10, 11, 14, 15];
    ones_b = b16(1);
    ones_h = d4(0x0001_0001);
    low_bytes = d4(0x00ff_00ff);
    low_halves = d4(0x0000_ffff);
    sign_b = b16(0x80);
    sign_h = d4(0x8000_8000);
    one_s = d4(0x3f80_0000);
    one_d = q2(0x3ff0_0000_0000_0000);
    two_s = d4(0x4000_0000);
    two_d = q2(0x4000_0000_0000_0000);
    three_halves_s = d4(0x3fc0_0000);
    three_halves_d = q2(0x3ff8_0000_0000_0000);
    two14_s = d4(0x4680_0000);
    two19_s = d4(0x4900_0000);
    infinity_s = d4(0x7f80_0000);
    /// Half of a number from here on has all its bits.
    halved_s = d4(0x0180_0000);
    halved_d = q2(0x0030_0000_0000_0000);
    /// For estimates: the smallest number with all its bits, and the distance from there to the first number that is too large.
    /// The second distance is 252 as an exponent too.
    normal_s = d4(0x0080_0000);
    root_most = d4(0x7f00_0000);
    reciprocal_most = d4(0x7e00_0000);
    /// The bits of a number that count, and what is added to them.
    root_bits = d4(0x00ff_0000);
    root_base = d4(0x4380_8000);
    root_exponent = d4(378);
    reciprocal_bits = d4(0x1fe);
    reciprocal_base = d4(0x201);
    ones_s = d4(1);
    ones_d = q2(1);
    all = b16(0xff);
    low_byte_s = d4(0xff);
    low_byte_d = q2(0xff);
    sixteen_h = d4(0x0010_0010);
    /// Zeros before the first one of a byte, as far as its low and its high nibble say. The smaller number is right.
    zeros_low = [8, 7, 6, 6, 5, 5, 5, 5, 4, 4, 4, 4, 4, 4, 4, 4];
    zeros_high = [8, 3, 2, 2, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    /// Distances of shifts.
    eight_b = b16(8);
    sixteen_b = b16(16);
    /// Where the second to the fourth register of a table begin and end, with the one above.
    thirty_two_b = b16(32);
    forty_eight_b = b16(48);
    sixty_four_b = b16(64);
    minus8_b = b16(0xf8);
    minus16_b = b16(0xf0);
    /// The powers of two up to 2^15, in two halves.
    powers_low = [1, 2, 4, 8, 16, 32, 64, 128, 0, 0, 0, 0, 0, 0, 0, 0];
    powers_high = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 4, 8, 16, 32, 64, 128];
    /// Half of what the upper half of a lane counts.
    half_h = d4(0x0080_0080);
    half_s = d4(0x8000);
    half_d = q2(1 << 31);
    quarter_d = q2(1 << 30);
    /// Structures of two members: one member to each half. And of four: four bytes of each member side by side.
    split_b = [0, 2, 4, 6, 8, 10, 12, 14, 1, 3, 5, 7, 9, 11, 13, 15];
    split_h = [0, 1, 4, 5, 8, 9, 12, 13, 2, 3, 6, 7, 10, 11, 14, 15];
    fourth_b = [0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15];
    fourth_h = [0, 1, 8, 9, 2, 3, 10, 11, 4, 5, 12, 13, 6, 7, 14, 15];
    /// The bytes whose number divided by 3 leaves 0, 1 or 2.
    third_0 = thirds(0);
    third_1 = thirds(1);
    third_2 = thirds(2);
    /// Structures of three members: a register with all lanes of one member to their order, and back.
    take_b0 = take_third(0, 1);
    take_b1 = take_third(1, 1);
    take_b2 = take_third(2, 1);
    take_h0 = take_third(0, 2);
    take_h1 = take_third(1, 2);
    take_h2 = take_third(2, 2);
    give_b0 = give_third(0, 1);
    give_b1 = give_third(1, 1);
    give_b2 = give_third(2, 1);
    give_h0 = give_third(0, 2);
    give_h1 = give_third(1, 2);
    give_h2 = give_third(2, 2);
}
