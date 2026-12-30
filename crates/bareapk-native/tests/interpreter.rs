//! The interpreter against the processor of the host, where that is an arm64.

#[cfg(all(unix, target_arch = "aarch64"))]
mod common;

#[cfg(all(unix, target_arch = "aarch64"))]
mod real {
    use super::common::*;
    use bareapk_native::a64::cpu::Cpu;
    use bareapk_native::a64::interp::{Flow, execute};
    use std::arch::global_asm;

    // Loads the registers from the state in x0, has one place for an instruction, and stores them again. The code uses no
    // address of its own, so it works where it is copied to.
    global_asm!(
        ".p2align 4",
        ".globl {start}",
        ".globl {slot}",
        ".globl {end}",
        "{start}:",
        "sub sp, sp, #208",
        "stp x19, x20, [sp, #0]",
        "stp x21, x22, [sp, #16]",
        "stp x23, x24, [sp, #32]",
        "stp x25, x26, [sp, #48]",
        "stp x27, x28, [sp, #64]",
        "stp x29, x30, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "str x0, [sp, #160]",
        "mrs x1, fpcr",
        "str x1, [sp, #168]",
        "add x1, x0, #{v}",
        "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [x1], #64",
        "ld1 {{v4.16b, v5.16b, v6.16b, v7.16b}}, [x1], #64",
        "ld1 {{v8.16b, v9.16b, v10.16b, v11.16b}}, [x1], #64",
        "ld1 {{v12.16b, v13.16b, v14.16b, v15.16b}}, [x1], #64",
        "ld1 {{v16.16b, v17.16b, v18.16b, v19.16b}}, [x1], #64",
        "ld1 {{v20.16b, v21.16b, v22.16b, v23.16b}}, [x1], #64",
        "ld1 {{v24.16b, v25.16b, v26.16b, v27.16b}}, [x1], #64",
        "ld1 {{v28.16b, v29.16b, v30.16b, v31.16b}}, [x1], #64",
        "ldr w1, [x0, #{fpcr}]",
        "msr fpcr, x1",
        "ldr w1, [x0, #{fpsr}]",
        "msr fpsr, x1",
        "ldr w1, [x0, #{nzcv}]",
        "msr nzcv, x1",
        "ldp x2, x3, [x0, #16]",
        "ldp x4, x5, [x0, #32]",
        "ldp x6, x7, [x0, #48]",
        "ldp x8, x9, [x0, #64]",
        "ldp x10, x11, [x0, #80]",
        "ldp x12, x13, [x0, #96]",
        "ldp x14, x15, [x0, #112]",
        "ldp x16, x17, [x0, #128]",
        "ldp x19, x20, [x0, #152]",
        "ldp x21, x22, [x0, #168]",
        "ldp x23, x24, [x0, #184]",
        "ldp x25, x26, [x0, #200]",
        "ldp x27, x28, [x0, #216]",
        "ldp x29, x30, [x0, #232]",
        "ldp x0, x1, [x0]",
        "{slot}:",
        "nop",
        "stp x0, x1, [sp, #176]",
        "ldr x0, [sp, #160]",
        "ldr x1, [sp, #176]",
        "str x1, [x0]",
        "ldr x1, [sp, #184]",
        "str x1, [x0, #8]",
        "stp x2, x3, [x0, #16]",
        "stp x4, x5, [x0, #32]",
        "stp x6, x7, [x0, #48]",
        "stp x8, x9, [x0, #64]",
        "stp x10, x11, [x0, #80]",
        "stp x12, x13, [x0, #96]",
        "stp x14, x15, [x0, #112]",
        "stp x16, x17, [x0, #128]",
        "stp x19, x20, [x0, #152]",
        "stp x21, x22, [x0, #168]",
        "stp x23, x24, [x0, #184]",
        "stp x25, x26, [x0, #200]",
        "stp x27, x28, [x0, #216]",
        "stp x29, x30, [x0, #232]",
        "mrs x1, nzcv",
        "str w1, [x0, #{nzcv}]",
        "mrs x1, fpsr",
        "str w1, [x0, #{fpsr}]",
        "add x1, x0, #{v}",
        "st1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [x1], #64",
        "st1 {{v4.16b, v5.16b, v6.16b, v7.16b}}, [x1], #64",
        "st1 {{v8.16b, v9.16b, v10.16b, v11.16b}}, [x1], #64",
        "st1 {{v12.16b, v13.16b, v14.16b, v15.16b}}, [x1], #64",
        "st1 {{v16.16b, v17.16b, v18.16b, v19.16b}}, [x1], #64",
        "st1 {{v20.16b, v21.16b, v22.16b, v23.16b}}, [x1], #64",
        "st1 {{v24.16b, v25.16b, v26.16b, v27.16b}}, [x1], #64",
        "st1 {{v28.16b, v29.16b, v30.16b, v31.16b}}, [x1], #64",
        "ldr x1, [sp, #168]",
        "msr fpcr, x1",
        "ldp x19, x20, [sp, #0]",
        "ldp x21, x22, [sp, #16]",
        "ldp x23, x24, [sp, #32]",
        "ldp x25, x26, [sp, #48]",
        "ldp x27, x28, [sp, #64]",
        "ldp x29, x30, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "add sp, sp, #208",
        "ret",
        "{end}:",
        start = sym harness_start,
        slot = sym harness_slot,
        end = sym harness_end,
        v = const std::mem::offset_of!(Cpu, v),
        nzcv = const std::mem::offset_of!(Cpu, nzcv),
        fpcr = const std::mem::offset_of!(Cpu, fpcr),
        fpsr = const std::mem::offset_of!(Cpu, fpsr),
    );

    unsafe extern "C" {
        fn harness_start();
        fn harness_slot();
        fn harness_end();
    }

    /// Copies of the harness, each with one instruction.
    struct Batch {
        base: usize,
        step: usize,
        size: usize,
    }

    impl Batch {
        fn new(all: &[u32]) -> Batch {
            let (start, slot, end) = (
                harness_start as *const () as usize,
                harness_slot as *const () as usize,
                harness_end as *const () as usize,
            );
            let step = end - start;
            let size = (step * all.len()).next_multiple_of(16384);
            // SAFETY: a fresh mapping gets copies of code that uses no address of its own. It becomes executable after that.
            unsafe {
                let p = libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                );
                assert_ne!(p, libc::MAP_FAILED);
                for (i, raw) in all.iter().enumerate() {
                    let at = p.cast::<u8>().add(i * step);
                    std::ptr::copy_nonoverlapping(start as *const u8, at, step);
                    at.add(slot - start).cast::<u32>().write(*raw);
                }
                assert_eq!(libc::mprotect(p, size, libc::PROT_READ | libc::PROT_EXEC), 0);
                // The instruction cache must see the new code.
                for at in (p as usize..p as usize + size).step_by(64) {
                    std::arch::asm!("dc cvau, {0}", "ic ivau, {0}", in(reg) at);
                }
                std::arch::asm!("dsb ish", "isb");
                Batch { base: p as usize, step, size }
            }
        }

        fn run(&self, i: usize, c: &mut Cpu) {
            // SAFETY: the code at this place is a copy of the harness, which follows the C calling convention.
            unsafe {
                let f: extern "C" fn(*mut Cpu) = std::mem::transmute(self.base + i * self.step);
                f(c);
            }
        }
    }

    impl Drop for Batch {
        fn drop(&mut self) {
            // SAFETY: the mapping was made in `new` and nobody runs it any more.
            unsafe { libc::munmap(self.base as *mut _, self.size) };
        }
    }

    #[repr(align(64))]
    struct Buffer([u8; 4096]);

    /// Names the instruction that the processor refused, which a crash alone would not tell.
    extern "C" fn refused(signal: i32, info: *mut libc::siginfo_t, _: *mut std::ffi::c_void) {
        // SAFETY: the system passes a valid structure, and for these signals its address is readable code or data.
        unsafe {
            let at = (*info).si_addr() as usize;
            let raw = if signal == libc::SIGILL { *(at as *const u32) } else { 0 };
            eprintln!("signal {signal} at {at:x}: {raw:08x} {:?}", bareapk_native::a64::decode::decode(raw));
            libc::_exit(3);
        }
    }

    fn compare(group: Group, rounds: usize) {
        for signal in [libc::SIGILL, libc::SIGSEGV, libc::SIGBUS] {
            // SAFETY: the handler only prints and ends the process.
            unsafe {
                let mut a: libc::sigaction = std::mem::zeroed();
                a.sa_sigaction = refused as *const () as usize;
                a.sa_flags = libc::SA_SIGINFO;
                libc::sigaction(signal, &a, std::ptr::null_mut());
            }
        }
        let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x1234_5678_9abc_def1);
        let mut r = Random(seed ^ group as u64);
        let mut wrong = std::collections::BTreeMap::<String, (usize, String)>::new();
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..rounds {
            let all: Vec<_> = (0..2000).map(|_| plain_instruction(&mut r, group)).collect();
            let batch = Batch::new(&all.iter().map(|a| a.0).collect::<Vec<_>>());
            seen.extend(all.iter().map(|(_, i)| kind_of(i)));
            for (k, (raw, inst)) in all.iter().enumerate() {
                let mut buffers = Box::new([Buffer([0; 4096]), Buffer([0; 4096])]);
                for _ in 0..4 {
                    let mut c = r.state();
                    if group == Group::Memory {
                        let mut fill = Random(r.next() | 1);
                        for b in buffers[0].0.chunks_mut(8) {
                            b.copy_from_slice(&fill.integer().to_le_bytes());
                        }
                        let start = buffers[0].0.as_ptr() as u64;
                        aim(&mut r, &mut c, inst, start);
                    }
                    let before = c.clone();
                    let content = buffers[0].0;
                    let mut real = c.clone();
                    batch.run(k, &mut real);
                    buffers[1].0 = buffers[0].0;
                    buffers[0].0 = content;
                    let flow = execute(&mut c, inst);
                    let mut text = difference(&real, &c).unwrap_or_default();
                    if flow != Flow::Next {
                        text += &format!("  the interpreter stopped: {flow:?}\n");
                    }
                    if group == Group::Memory && buffers[0].0 != buffers[1].0 {
                        text += "  memory differs\n";
                    }
                    if !text.is_empty() {
                        let name = format!("{inst:?}");
                        let e = wrong.entry(kind_of(inst)).or_insert_with(|| {
                            (
                                0,
                                format!(
                                    "{raw:08x} {name}\n{}real but interpreted:\n{text}",
                                    describe(&before, *raw)
                                ),
                            )
                        });
                        e.0 += 1;
                    }
                }
            }
        }
        if std::env::var_os("KINDS").is_some() {
            eprintln!("{} kinds: {seen:?}", seen.len());
        }
        let missing: Vec<_> = expected(group).filter(|k| !seen.contains(*k)).collect();
        assert!(missing.is_empty(), "the test never met {missing:?}");
        if !wrong.is_empty() {
            let mut out = String::new();
            for (kind, (n, text)) in wrong.iter().take(12) {
                out += &format!("--- {kind}: {n} times\n{text}");
            }
            panic!("{} kinds of instructions differ\n{out}", wrong.len());
        }
    }

    #[test]
    fn integer_instructions() {
        compare(Group::Integer, 40);
    }

    #[test]
    fn memory_instructions() {
        compare(Group::Memory, 25);
    }

    #[test]
    fn float_instructions() {
        compare(Group::Float, 60);
    }

    #[test]
    fn vector_instructions() {
        compare(Group::Vector, 100);
    }
}
