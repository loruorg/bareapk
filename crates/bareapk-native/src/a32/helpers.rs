//! The page at the end of the address space in which the kernel of 32-bit Arm has some functions for programs. Code for
//! processors before version 7 calls them for atomic operations, barriers and the thread register, and so do libraries that
//! were made for all processors.
//!
//! The functions here do what the documentation of the kernel says, with the instructions of version 7. They run as guest
//! code.

/// Where the page is for the program.
pub const PAGE: u32 = 0xffff_0000;
pub const SIZE: usize = 4096;

const BARRIER: u32 = 0xf57f_f05b;
const RETURN: u32 = 0xe12f_ff1e;

/// `cmpxchg64`: puts `*r1` into `*r2` when that has the value `*r0`. Zero and the carry say that it did.
const EXCHANGE_LONG: [u32; 13] = [
    0xe92d_40f0, // push {r4-r7, lr}
    0xe1c0_40d0, // ldrd r4, r5, [r0]
    0xe1c1_60d0, // ldrd r6, r7, [r1]
    BARRIER,
    0xe1b2_0f9f, // ldrexd r0, r1, [r2]
    0xe030_3004, // eors r3, r0, r4
    0x0031_3005, // eorseq r3, r1, r5
    0x01a2_3f96, // strexdeq r3, r6, r7, [r2]
    0x0333_0001, // teqeq r3, #1
    0x0aff_fff9, // beq, back to the load
    BARRIER,
    0xe273_0000, // rsbs r0, r3, #0
    0xe8bd_80f0, // pop {r4-r7, pc}
];

/// `cmpxchg`: the same for the value `r0`, the new value `r1` and the place `r2`.
const EXCHANGE: [u32; 8] = [
    BARRIER,
    0xe192_3f9f, // ldrex r3, [r2]
    0xe053_3000, // subs r3, r3, r0
    0x0182_3f91, // strexeq r3, r1, [r2]
    0x0333_0001, // teqeq r3, #1
    0x0aff_fffa, // beq, back to the load
    0xe273_0000, // rsbs r0, r3, #0
    0xeaff_ffef, // b, to the barrier with its return
];

/// How many of the functions exist.
const VERSION: u32 = 5;

/// The contents of the page.
pub fn page() -> [u8; SIZE] {
    let mut page = [0; SIZE];
    let mut put = |at: usize, words: &[u32]| {
        for (to, w) in page[at..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *to = w.to_le_bytes();
        }
    };
    put(0xf60, &EXCHANGE_LONG);
    put(0xfa0, &[BARRIER, RETURN]);
    put(0xfc0, &EXCHANGE);
    // `get_tls`: mrc p15, 0, r0, c13, c0, 3.
    put(0xfe0, &[0xee1d_0f70, RETURN]);
    put(0xffc, &[VERSION]);
    page
}

#[cfg(test)]
mod tests {
    use bareapk_os::abi::*;
    use bareapk_os::{Os, OsConfig};

    use super::*;
    use crate::a64::engine::{Engine, How, Shared};
    use crate::abi::Abi;
    use crate::cpu::{C, Cpu, Stop};
    use crate::user;

    #[test]
    fn functions_do_what_the_kernel_says() {
        let mut config = OsConfig::default();
        config.uname.machine = "armv8l".into();
        let os = Os::new(config).unwrap();
        bareapk_os::fault::install();
        let (len, all) = (3 * SIZE, MAP_PRIVATE | MAP_ANONYMOUS);
        // SAFETY: a new mapping changes nothing that exists.
        let place = unsafe { os.mmap(0, len, PROT_READ | PROT_WRITE, all, -1, 0) }.unwrap();
        let at = place as u32;
        // The functions, a caller, and then data and a stack.
        user::write_bytes(place as u64, &page()).unwrap();
        // blx r7, svc #0
        let caller = place as u64 + SIZE as u64;
        user::write(caller, 0xe12f_ff37u32).unwrap();
        user::write(caller + 4, 0xef00_0000u32).unwrap();
        let data = place as u64 + 2 * SIZE as u64;
        for translated in [false, true] {
            let shared = Shared::new(0..0, Abi::Arm32, How::Best);
            if translated {
                shared.translate_all()
            } else {
                shared.interpret_only()
            }
            let mut engine = Engine::default();
            let mut call = |offset: u32, r: [u32; 3]| {
                let mut c = Cpu { pc: caller as u32 as u64, tpidr: 0x1234_5678, ..Cpu::default() };
                for (x, r) in c.x.iter_mut().zip(r) {
                    *x = r as u64;
                }
                c.x[7] = (at + offset) as u64;
                c.x[13] = (at + len as u32) as u64;
                assert_eq!(engine.run(&mut c, &shared, 10_000, &|_| true), Ok(Stop::Service));
                (c.x[0] as u32, c.nzcv & C != 0)
            };
            let there = data as u32;
            user::write(data, 5u32).unwrap();
            assert_eq!(call(0xfc0, [5, 6, there]), (0, true));
            assert_eq!(user::read::<u32>(data), Ok(6));
            let (r, carry) = call(0xfc0, [5, 7, there]);
            assert!(r != 0 && !carry);
            assert_eq!(user::read::<u32>(data), Ok(6));
            // Two values of 64 bits, and the place behind them.
            for (k, v) in [0x1_0000_0002u64, 0x3_0000_0004, 0x1_0000_0002].into_iter().enumerate() {
                user::write(data + 8 + 8 * k as u64, v).unwrap();
            }
            let places = [there + 8, there + 16, there + 24];
            assert_eq!(call(0xf60, places), (0, true));
            assert_eq!(user::read::<u64>(data + 24), Ok(0x3_0000_0004));
            let (r, carry) = call(0xf60, places);
            assert!(r != 0 && !carry);
            assert_eq!(call(0xfa0, [9, 0, 0]).0, 9);
            assert_eq!(call(0xfe0, [0; 3]).0, 0x1234_5678);
        }
        // SAFETY: nobody runs code there any more.
        unsafe { os.munmap(place, len) }.unwrap();
    }
}
