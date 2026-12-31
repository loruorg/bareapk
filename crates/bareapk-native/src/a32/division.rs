//! The functions of the C library that divide, as the instruction of arm64 for that.

use super::expand::reg::T;
use crate::a64::inst::Shift;
use crate::front::words::*;
use crate::front::{Item, Items};
use crate::functions::Division;

/// What stands in the place of the function at `entry`. A division by zero runs the code that is there, because every C
/// library has its own way to tell that error.
pub fn items(d: Division, entry: u64) -> Items {
    const NE: u8 = 1;
    let size = if d.wide { WIDE } else { 0 };
    let (number, by) = if d.wide { (T[0], T[1]) } else { (0, 1) };
    let (quotient, rest) = (T[2], T[3]);
    let mut words = vec![];
    if d.wide {
        // Two registers have each number, the lower half first.
        words.push(shifted(ORR | WIDE, number, 0, 1, Shift::Lsl, 32));
        words.push(shifted(ORR | WIDE, by, 2, 3, Shift::Lsl, 32));
    }
    words.push(three(SUBS | size, ZR, by, ZR));
    let mut body = vec![three(if d.signed { SDIV } else { UDIV } | size, quotient, number, by)];
    if d.rest {
        body.push(four(MSUB | size, rest, quotient, by, number));
    }
    for (r, to) in [(quotient, 0), (rest, if d.wide { 2 } else { 1 })].into_iter().take(1 + d.rest as usize) {
        body.push(mov(to, r));
        if d.wide {
            body.push(lsr_wide(to + 1, r, 32));
        }
    }
    let mut out: Vec<Item> = words.into_iter().map(Item::Word).collect();
    out.push(Item::Unless(NE, body.len() as u16 + 1));
    out.extend(body.into_iter().map(Item::Word));
    out.push(Item::Return(14));
    // The interpreter goes on with the first instruction of the function.
    out.push(Item::Undefined);
    out.into_iter().map(|item| (item, entry)).collect()
}

#[cfg(test)]
mod tests {
    use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ, PROT_WRITE};
    use bareapk_os::{Os, OsConfig};

    use crate::a64::engine::{Engine, How, Shared};
    use crate::abi::Abi;
    use crate::cpu::{Cpu, Stop};
    #[cfg(target_arch = "x86_64")]
    use crate::functions::Function;
    use crate::functions::{DIVISIONS, Shortcut};

    const SIZE: usize = 1 << 16;
    #[cfg(target_arch = "x86_64")]
    const TEXT: usize = 1 << 12;

    /// Memory of a guest with 32 bits: `blx r4` and `svc #0`, then a function that returns 77 at `at + 64 * n`.
    struct Guest {
        os: std::sync::Arc<Os>,
        at: usize,
        shared: Shared,
        engine: Engine,
    }

    impl Guest {
        /// `None` when this processor has no translator.
        fn new() -> Option<Guest> {
            let mut config = OsConfig::default();
            config.uname.machine = "armv8l".into();
            let os = Os::new(config).unwrap();
            // SAFETY: a new mapping changes nothing that exists.
            let at = unsafe { os.mmap(0, SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) }
                .unwrap();
            bareapk_os::fault::install();
            let shared = Shared::new(0..0, Abi::Arm32, How::Best);
            shared.translate_all();
            let g = Guest { os, at, shared, engine: Engine::default() };
            for (at, word) in [(0, 0xe12f_ff34u32), (4, 0xef00_0000)] {
                g.write(at, &word.to_le_bytes());
            }
            for n in 1..32 {
                // `mov r0, #77` and `bx lr`.
                g.write(64 * n, &0xe3a0_004du32.to_le_bytes());
                g.write(64 * n + 4, &0xe12f_ff1eu32.to_le_bytes());
            }
            if g.shared.translates() {
                return Some(g);
            }
            eprintln!("SKIPPED: this processor cannot run translated code");
            None
        }

        fn write(&self, at: usize, bytes: &[u8]) {
            assert!(at + bytes.len() <= SIZE);
            // SAFETY: the bytes lie in the mapping, which lives as long as this value.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.at + at) as *mut u8, bytes.len()) };
        }

        /// The address of a place as the guest has it.
        fn address(&self, at: usize) -> u32 {
            (self.at + at) as u32
        }

        /// Calls function `n` and returns the first registers, with the result.
        fn call(&mut self, n: usize, a: [u32; 4]) -> ([u32; 4], Result<Stop, bareapk_os::fault::Fault>) {
            let mut c = Cpu::default();
            a.iter().zip(&mut c.x).for_each(|(v, x)| *x = *v as u64);
            c.x[4] = self.address(64 * n) as u64;
            c.pc = self.address(0) as u64;
            let stop = self.engine.run(&mut c, &self.shared, 1000, &|_| true);
            assert!(c.x[..15].iter().all(|x| x >> 32 == 0), "{:x?}", &c.x[..15]);
            (std::array::from_fn(|i| c.x[i] as u32), stop)
        }
    }

    impl Drop for Guest {
        fn drop(&mut self) {
            // SAFETY: nobody runs code there any more.
            let _ = unsafe { self.os.munmap(self.at, SIZE) };
        }
    }

    #[test]
    fn quotients_and_rests() {
        let Some(mut g) = Guest::new() else { return };
        let values = [0u64, 1, 2, 3, 10, 77, 0x7fff_ffff, 0x8000_0000, 0xffff_fffe, 0xffff_ffff];
        let halves = |v: u64| [v as u32, (v >> 32) as u32];
        for (k, (name, d)) in DIVISIONS.into_iter().enumerate() {
            g.shared.functions.put(g.address(64 * (k + 1)) as u64, Shortcut::Division(d));
            for (n, by) in values.iter().flat_map(|n| values.map(|by| (*n, by))) {
                // The upper halves count only for the wide ones.
                let (n, by) =
                    if d.wide { (n << 32 | by ^ n, by << 32 >> (n & 63) | by & 1) } else { (n, by) };
                let ([a, b], [c, e]) = (halves(n), halves(by));
                let (r, stop) = g.call(k + 1, if d.wide { [a, b, c, e] } else { [a, c, 5, 6] });
                assert_eq!(stop, Ok(Stop::Service), "{name}");
                if by == 0 {
                    assert_eq!(r[0], 77, "{name}: a division by zero belongs to the C library");
                    continue;
                }
                let (quotient, rest) = match (d.signed, d.wide) {
                    (false, _) => (n / by, n % by),
                    (true, false) => {
                        let (n, by) = (n as i32, by as i32);
                        (n.wrapping_div(by) as u32 as u64, n.wrapping_rem(by) as u32 as u64)
                    }
                    (true, true) => {
                        let (n, by) = (n as i64, by as i64);
                        (n.wrapping_div(by) as u64, n.wrapping_rem(by) as u64)
                    }
                };
                let ([q, more], [s, t]) = (halves(quotient), halves(rest));
                let place = format!("{name}: {n:x} by {by:x}");
                if d.wide {
                    assert_eq!(r[..2], [q, more], "{place}");
                    assert!(!d.rest || r[2..] == [s, t], "{place}: {r:x?}");
                } else {
                    assert_eq!(r[0], q, "{place}");
                    assert!(!d.rest || r[1] == s, "{place}: {r:x?}");
                }
            }
        }
    }

    /// Functions of the host get addresses of this program, and the guest gets its own ones back. Hosts of other types run
    /// the functions of the guest.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn functions_of_the_host_know_the_window() {
        use Function::*;
        let Some(mut g) = Guest::new() else { return };
        g.write(TEXT, b"one:two\0");
        let (text, to) = (g.address(TEXT), g.address(TEXT + 100));
        let cases: [(Function, [u32; 4], u32); 9] = [
            (Length, [text, 0, 0, 0], 7),
            (LengthUpTo, [text, 3, 0, 0], 3),
            (FindInText, [text, b':' as u32, 0, 0], text + 3),
            (FindInText, [text, b'x' as u32, 0, 0], 0),
            (FindLast, [text, b'o' as u32, 7, 0], text + 6),
            (Fill, [to, b'-' as u32, 20, 0], to),
            (Move, [to + 1, text, 3, 0], to + 1),
            (CopyText, [to + 8, text, 0, 0], to + 8),
            (CompareTexts, [to + 8, text, 0, 0], 0),
        ];
        for (k, (f, a, expected)) in cases.into_iter().enumerate() {
            g.shared.functions.put(g.address(64 * (k + 1)) as u64, Shortcut::Function(f));
            assert_eq!(g.call(k + 1, a), (([expected, a[1], a[2], a[3]]), Ok(Stop::Service)), "{f:?}");
        }
        let mut all = [0u8; 20];
        // SAFETY: the bytes lie in the mapping.
        unsafe { std::ptr::copy_nonoverlapping((g.at + TEXT + 100) as *const u8, all.as_mut_ptr(), 20) };
        assert_eq!(&all, b"-one----one:two\0----");
        // An address without memory is a fault of the guest.
        let (r, stop) = g.call(1, [16, 0, 0, 0]);
        assert!(r[0] == 16 && stop.is_err(), "{r:x?} {stop:?}");
    }
}
