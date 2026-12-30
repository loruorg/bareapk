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
            /// Writes the constants to `at`. Returns their size.
            ///
            /// # Safety
            /// 4 KB at `at` must be writable.
            pub unsafe fn write(at: *mut u8) -> (Consts, usize) {
                let mut c = Consts::default();
                let mut n = 0;
                $(
                    let v: [u8; 16] = $value;
                    // SAFETY: all of them together are shorter than the 4 KB that the caller promises.
                    unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), at.add(n), 16) };
                    c.$name = at as u64 + n as u64;
                    n += 16;
                )*
                c.fp_flags = at as u64 + n as u64;
                for i in 0..256usize {
                    let (zero, parity, carry) = (i >> 6 & 1 != 0, i >> 2 & 1 != 0, i & 1 != 0);
                    // Unordered: C and V. Equal: Z and C. Less: N. Greater: C.
                    let (n_, z, c_, v) = match (parity, zero, carry) {
                        (true, ..) => (false, false, true, true),
                        (_, true, _) => (false, true, true, false),
                        (.., true) => (true, false, false, false),
                        _ => (false, false, true, false),
                    };
                    let word = (n_ as u16) << 15 | (z as u16) << 14 | (c_ as u16) << 8 | v as u16;
                    // SAFETY: as above.
                    unsafe { at.add(n + 2 * i).cast::<u16>().write_unaligned(word) };
                }
                (c, n + 512)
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
}
