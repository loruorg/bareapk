//! Functions of the C library that the host runs itself. Translated code for them is slower than what the host has, because
//! they are written for one processor, and programs call them all the time.

use crate::abi::Abi;
use crate::cpu::Cpu;
use crate::user::{self, place};

/// What a function does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Function {
    /// `memcpy` too, because a copy over itself must not do worse things here than on a phone.
    Move,
    Fill,
    Compare,
    Find,
    FindLast,
    Length,
    LengthUpTo,
    CompareTexts,
    CompareTextsUpTo,
    FindInText,
    CopyText,
}

/// A division, which compilers for 32-bit Arm leave to a function, because the first of these processors have no instruction
/// for it. The names say what it leaves in the registers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Division {
    pub signed: bool,
    /// Numbers of 64 bits.
    pub wide: bool,
    /// The rest stands behind the quotient.
    pub rest: bool,
}

/// What stands in the place of the code of a function.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shortcut {
    Function(Function),
    /// Only for guests of 32-bit Arm.
    Division(Division),
}

/// The names in the C library.
pub const NAMES: [(&str, Function); 14] = [
    ("memcpy", Function::Move),
    ("memmove", Function::Move),
    ("memset", Function::Fill),
    ("memcmp", Function::Compare),
    ("bcmp", Function::Compare),
    ("memchr", Function::Find),
    ("memrchr", Function::FindLast),
    ("strlen", Function::Length),
    ("strnlen", Function::LengthUpTo),
    ("strcmp", Function::CompareTexts),
    ("strncmp", Function::CompareTextsUpTo),
    ("strchr", Function::FindInText),
    ("index", Function::FindInText),
    ("strcpy", Function::CopyText),
];

const fn division(signed: bool, wide: bool, rest: bool) -> Division {
    Division { signed, wide, rest }
}

pub const DIVISIONS: [(&str, Division); 10] = [
    ("__aeabi_uidiv", division(false, false, false)),
    ("__udivsi3", division(false, false, false)),
    ("__aeabi_idiv", division(true, false, false)),
    ("__divsi3", division(true, false, false)),
    ("__aeabi_uidivmod", division(false, false, true)),
    ("__aeabi_idivmod", division(true, false, true)),
    ("__aeabi_uldivmod", division(false, true, true)),
    ("__aeabi_ldivmod", division(true, true, true)),
    ("__udivdi3", division(false, true, false)),
    ("__divdi3", division(true, true, false)),
];

/// Bytes of a text that are looked at together. No such part crosses a page, so nothing behind the text is touched that could
/// fault.
const PART: usize = 32;

/// The first place from `at` on where `f` finds something in a part of 32 bytes.
///
/// # Safety
/// The caller guards against a fault, and memory up to the place that `f` finds can be read.
unsafe fn search(at: usize, f: impl Fn(&[u8; PART]) -> u32) -> usize {
    let start = at & !(PART - 1);
    // SAFETY: a part that begins at a multiple of its size lies in one page, and the text is in it.
    let mut found = f(unsafe { &*(place(start) as *const [u8; PART]) }) >> (at - start) << (at - start);
    let mut part = start;
    while found == 0 {
        part += PART;
        // SAFETY: the text goes on here, because it has not ended before.
        found = f(unsafe { &*(part as *const [u8; PART]) });
    }
    part + found.trailing_zeros() as usize
}

/// One bit for each byte that `f` accepts.
#[inline(always)]
fn bits(part: &[u8; PART], f: impl Fn(u8) -> bool) -> u32 {
    let hits: [u8; PART] = std::array::from_fn(|i| if f(part[i]) { 0xff } else { 0 });
    gather(&hits)
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn gather(hits: &[u8; PART]) -> u32 {
    use std::arch::x86_64::{_mm_loadu_si128, _mm_movemask_epi8};
    // SAFETY: every processor of this type has SSE2, and both halves have 16 bytes.
    unsafe {
        let half = |at: usize| _mm_movemask_epi8(_mm_loadu_si128(hits.as_ptr().add(at).cast())) as u32;
        half(0) | half(16) << 16
    }
}

#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
fn gather(hits: &[u8; PART]) -> u32 {
    hits.iter().enumerate().fold(0, |m, (i, h)| m | (*h as u32 & 1) << i)
}

/// # Safety
/// As for [`search`].
unsafe fn length(at: usize) -> usize {
    // SAFETY: the text ends with a zero.
    unsafe { search(at, |p| bits(p, |b| b == 0)) - at }
}

/// The difference of the first bytes that are not the same, or zero when `end` says that all was compared.
///
/// # Safety
/// The caller guards against a fault.
unsafe fn compare_texts(a: usize, b: usize, most: usize) -> i32 {
    if most == 0 {
        return 0;
    }
    let (a, b, mut i) = (place(a), place(b), 0);
    while i < most {
        // Eight bytes at once while both lie in their pages.
        let near_end = |at: usize| at & 0xfff > 0x1000 - 8;
        if !near_end(a + i) && !near_end(b + i) && most - i >= 8 {
            // SAFETY: eight bytes of a page with a byte that belongs to the text.
            let [x, y] = unsafe {
                [((a + i) as *const u64).read_unaligned(), ((b + i) as *const u64).read_unaligned()]
            };
            const LOW: u64 = 0x0101_0101_0101_0101;
            let has_zero = x.wrapping_sub(LOW) & !x & LOW << 7;
            if x == y && has_zero == 0 {
                i += 8;
                continue;
            }
        }
        // SAFETY: the texts have not ended before.
        let [x, y] = unsafe { [*((a + i) as *const u8), *((b + i) as *const u8)] };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
        i += 1;
    }
    0
}

/// A function with its arguments in registers. Addresses are those of this program.
pub type Entry = unsafe extern "C" fn(u64, u64, u64) -> u64;

impl Function {
    /// How many of its first arguments are addresses.
    pub fn addresses(self) -> usize {
        match self {
            Function::Move
            | Function::Compare
            | Function::CompareTexts
            | Function::CompareTextsUpTo
            | Function::CopyText => 2,
            _ => 1,
        }
    }

    /// The function alone. Whoever calls it guards against a fault, and what it writes must be memory of the guest.
    pub fn entry(self) -> Entry {
        macro_rules! entries {
            ($($name:ident)*) => {
                match self {
                    $(Function::$name => {
                        unsafe extern "C" fn run(x: u64, y: u64, n: u64) -> u64 {
                            // SAFETY: as the caller of `entry` promises.
                            unsafe { call(Function::$name, [x, y, n]) }
                        }
                        run
                    })*
                }
            };
        }
        entries! {
            Move Fill Compare Find FindLast Length LengthUpTo CompareTexts CompareTextsUpTo FindInText CopyText
        }
    }
}

/// The first place of a byte in a range, or zero.
///
/// # Safety
/// As for [`search`].
#[inline(always)]
unsafe fn find(x: usize, byte: u8, n: usize) -> u64 {
    if n == 0 {
        return 0;
    }
    let end = x.saturating_add(n);
    // The last part of the range ends the search too.
    let last = (end - 1) & !(PART - 1);
    let mut part = x & !(PART - 1);
    // SAFETY: each part begins at a multiple of its size, so it lies in one page, and the range has some of its bytes.
    let look = |part: usize| bits(unsafe { &*(place(part) as *const [u8; PART]) }, |b| b == byte);
    let mut found = look(part) >> (x - part) << (x - part);
    while found == 0 && part < last {
        part += PART;
        found = look(part);
    }
    let at = part + found.trailing_zeros() as usize;
    if found != 0 && at < end { at as u64 } else { 0 }
}

/// # Safety
/// The caller guards against a fault. What the function writes must be memory of the guest.
#[inline(always)]
unsafe fn call(f: Function, a: [u64; 3]) -> u64 {
    let [x, y, n] = a.map(|v| v as usize);
    // SAFETY: as the caller promises, and as the C library demands of its callers.
    unsafe {
        match f {
            Function::Move => {
                if n != 0 {
                    std::ptr::copy(place(y) as *const u8, place(x) as *mut u8, n);
                }
                x as u64
            }
            Function::Fill => {
                if n != 0 {
                    std::ptr::write_bytes(place(x) as *mut u8, y as u8, n);
                }
                x as u64
            }
            Function::Compare if n == 0 => 0,
            Function::Compare => {
                let (x, y, mut i) = (place(x), place(y), 0);
                while n - i >= 8 {
                    let [p, q] = [x + i, y + i].map(|at| (at as *const u64).read_unaligned());
                    if p != q {
                        // The first byte in memory decides.
                        return if p.swap_bytes() < q.swap_bytes() { -1i64 as u64 } else { 1 };
                    }
                    i += 8;
                }
                while i < n {
                    let [p, q] = [x + i, y + i].map(|at| *(at as *const u8));
                    if p != q {
                        return (p as i64 - q as i64) as u64;
                    }
                    i += 1;
                }
                0
            }
            Function::Find => find(x, y as u8, n),
            Function::FindLast => {
                let byte = y as u8;
                (0..n).rev().find(|i| *(place(x + i) as *const u8) == byte).map_or(0, |i| (x + i) as u64)
            }
            Function::Length => length(x) as u64,
            Function::LengthUpTo => match find(x, 0, y) {
                0 => y as u64,
                at => at - x as u64,
            },
            Function::CompareTexts => compare_texts(x, y, usize::MAX) as i64 as u64,
            Function::CompareTextsUpTo => compare_texts(x, y, n) as i64 as u64,
            Function::FindInText => {
                let byte = y as u8;
                let at = search(x, |p| bits(p, |b| b == byte || b == 0));
                if *(at as *const u8) == byte { at as u64 } else { 0 }
            }
            Function::CopyText => {
                std::ptr::copy(y as *const u8, place(x) as *mut u8, length(y) + 1);
                x as u64
            }
        }
    }
}

/// Runs a function with the arguments in the registers of the guest and leaves the result there. The caller goes back to the
/// program.
pub fn run(cpu: &mut Cpu, abi: Abi, f: Function) {
    let mut a = [0, 1, 2].map(|i| cpu.x[abi.arguments()[i]]);
    if !abi.is_wide() {
        a[..f.addresses()].iter_mut().for_each(|at| *at = user::host(*at));
    }
    // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
    let r = unsafe { call(f, a) };
    // The register for results has number 0 on all of them.
    cpu.x[0] = abi.address(r);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(f: Function, a: [u64; 3]) -> u64 {
        let mut c = Cpu::default();
        c.x[..3].copy_from_slice(&a);
        run(&mut c, Abi::Arm64, f);
        c.x[0]
    }

    /// Nobody has the address zero, and a program that gives it gets a fault.
    #[test]
    fn the_address_zero_is_a_fault() {
        use Function::*;
        let text = c"text".as_ptr() as u64;
        let one_is_zero = [Move, Compare, CompareTexts, CompareTextsUpTo, CopyText];
        let cases =
            one_is_zero.iter().flat_map(|f| [(*f, [0, 0, 8]), (*f, [0, text, 4]), (*f, [text, 0, 4])]);
        let others = [Fill, Find, FindLast, Length, LengthUpTo, FindInText].map(|f| (f, [0, 8, 8]));
        for (f, a) in cases.chain(others) {
            // SAFETY: the functions own nothing, and none of these calls writes.
            let result = unsafe { bareapk_os::fault::guard(|| _ = f.entry()(a[0], a[1], a[2])) };
            assert!(result.is_err_and(|fault| fault.address < 8), "{f:?} {a:x?}");
        }
        // Without a length, nobody looks at the address.
        for f in [Move, Fill, Compare, Find, FindLast, LengthUpTo, CompareTextsUpTo] {
            one(f, [0, 0, 0]);
        }
    }

    #[test]
    fn functions_do_what_the_c_library_does() {
        let mut b = vec![b'x'; 300];
        for start in [0, 1, 31, 33] {
            for len in [0, 1, 7, 31, 32, 63, 100] {
                b.fill(b'x');
                b[start + len] = 0;
                if len > 0 {
                    b[start + len - 1] = b'y';
                }
                let at = b.as_ptr() as u64 + start as u64;
                let end = at + len as u64;
                assert_eq!(one(Function::Length, [at, 0, 0]), len as u64);
                assert_eq!(one(Function::LengthUpTo, [at, 50, 0]), len.min(50) as u64);
                let last = if len > 0 { end - 1 } else { 0 };
                assert_eq!(one(Function::FindInText, [at, b'y' as u64, 0]), last);
                assert_eq!(one(Function::FindInText, [at, 0, 0]), end);
                assert_eq!(one(Function::Find, [at, b'y' as u64, len as u64]), last);
                assert_eq!(one(Function::Find, [at, b'z' as u64, len as u64]), 0);
                assert_eq!(one(Function::FindLast, [at, b'y' as u64, 200]), last);
                let copy = b.clone();
                let other = copy.as_ptr() as u64 + start as u64;
                assert_eq!(one(Function::CompareTexts, [at, other, 0]), 0);
                assert_eq!(one(Function::Compare, [at, other, 200]), 0);
                if len > 0 {
                    b[start + len - 1] = b'a';
                    assert!((one(Function::CompareTexts, [at, other, 0]) as i64) < 0);
                    assert!((one(Function::Compare, [other, at, 200]) as i64) > 0);
                    assert_eq!(one(Function::CompareTextsUpTo, [at, other, len as u64 - 1]), 0);
                }
            }
        }
        let mut c = *b"abcdefgh";
        let at = c.as_mut_ptr() as u64;
        assert_eq!(one(Function::Move, [at + 2, at, 4]), at + 2);
        assert_eq!(one(Function::Fill, [at, b'-' as u64, 2]), at);
        assert_eq!(&c, b"--abcdgh");
    }
}
