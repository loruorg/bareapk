//! The translator against the interpreter: single instructions and random programs.

#![cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]

mod common;

use bareapk_native::a64::cpu::{Cpu, Stop};
use bareapk_native::a64::engine::{Engine, How, Shared};
use bareapk_native::a64::inst::*;
use bareapk_native::a64::interp::{Flow, step};
use bareapk_native::a64::uses::Uses;
use common::*;

/// `BRK #7`, which ends a program.
const END: u32 = 0xd420_00e0;
/// Offsets reach 64 KB forward, and the base moves by up to 1 KB with each instruction.
const BUFFER: usize = 1 << 18;

/// Flags whose moment differs on x86-64: inexact and underflow at the border, and denormal operands.
const LENIENT: u32 = if cfg!(target_arch = "aarch64") { 0 } else { 0x10 | 0x08 | 0x80 };
/// "Invalid" after a comparison with a quiet NaN is missing there.
const INVALID: u32 = if cfg!(target_arch = "aarch64") { 0 } else { 1 };

fn compares(i: &Inst) -> bool {
    match i {
        Inst::FpCompare { .. } | Inst::FpCondCompare { .. } => true,
        Inst::V3Fp { op, .. } => matches!(op, V3Fp::CmGe | V3Fp::CmGt | V3Fp::AcGe | V3Fp::AcGt),
        Inst::V2Fp { op, .. } => matches!(op, V2Fp::CmGe0 | V2Fp::CmGt0 | V2Fp::CmLe0 | V2Fp::CmLt0),
        _ => false,
    }
}

struct Code {
    memory: Vec<u32>,
}

impl Code {
    /// Room for programs, one page more than they need.
    fn new() -> Code {
        Code { memory: vec![END; 1 << 16] }
    }

    fn put(&mut self, at: usize, program: &[u32]) -> u64 {
        self.memory[at..at + program.len()].copy_from_slice(program);
        self.memory[at + program.len()] = END;
        self.memory[at..].as_ptr() as u64
    }
}

/// Runs to the end. False when an atomic access is misaligned, which x86 allows and the guest's processor does not.
fn interpret(c: &mut Cpu, limit: usize) -> bool {
    for _ in 0..limit {
        match step(c) {
            Flow::Stop(Stop::Break(7)) => return true,
            Flow::Stop(Stop::Break(0xfffe)) => return false,
            Flow::Stop(s) => panic!("{s:?} at {:x}", c.pc),
            _ => {}
        }
    }
    panic!("the program does not end");
}

fn translate(shared: &Shared, engine: &mut Engine, c: &mut Cpu) {
    let pc = c.pc;
    engine.heat(shared, c, pc);
    loop {
        match engine.run(c, shared, 1 << 20, &|_| true) {
            Ok(Stop::Break(7)) => return,
            Ok(Stop::Budget) => {}
            other => panic!("{other:?} at {:x}, start {pc:x}", c.pc),
        }
    }
}

/// The results of a fused operation are the same, but for two cases. Which NaN comes out when several go in is not fixed
/// between the engines. And with `flush`, a result that only rounding makes a normal number is zero on arm64, while x86-64
/// keeps the smallest normal number.
fn close(a: u128, b: u128, double: bool, flush: bool) -> bool {
    let (size, lanes) = if double { (64, 2) } else { (32, 4) };
    (0..lanes).all(|i| {
        let (x, y) = ((a >> (i * size)) as u64, (b >> (i * size)) as u64);
        let (x, y) = if double { (x, y) } else { (x as u32 as u64, y as u32 as u64) };
        let is_nan =
            |v: u64| if double { f64::from_bits(v).is_nan() } else { f32::from_bits(v as u32).is_nan() };
        let (sign, smallest) = if double { (1 << 63, 1 << 52) } else { (1 << 31, 1 << 23) };
        let flushed = flush && x == y & sign && y & !sign == smallest;
        x == y || flushed || (is_nan(x) && is_nan(y))
    })
}

fn is_fused(i: &Inst) -> Option<bool> {
    match *i {
        Inst::Fp3 { ty, .. } => Some(ty == 1),
        Inst::V3Fp { op: V3Fp::Mla | V3Fp::Mls, double, .. } => Some(double),
        Inst::VIndexed { op: VIndexed::Fp(V3Fp::Mla | V3Fp::Mls), size, .. } => Some(size == 3),
        _ => None,
    }
}

/// How a test translates.
#[derive(Clone, Copy, Debug)]
enum Form {
    Of(How),
    /// All calculations in the form for those that have often had no number as their result.
    WithoutSignals,
}

impl Form {
    fn start(self) -> (Shared, Engine) {
        let how = if let Form::Of(how) = self { how } else { How::Best };
        let shared = Shared::new(0..0, bareapk_native::Abi::Arm64, how);
        if matches!(self, Form::WithoutSignals) {
            shared.expect_invalid();
        }
        (shared, Engine::default())
    }
}

fn singles(group: Group, count: usize) {
    std::thread::scope(|s| {
        for how in [How::Best, How::NoRegisters, How::Old] {
            s.spawn(move || singles_with(group, count, Form::Of(how)));
        }
        if matches!(group, Group::Float | Group::Vector) {
            s.spawn(move || singles_with(group, count / 2, Form::WithoutSignals));
        }
    });
}

fn singles_with(group: Group, count: usize, how: Form) {
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x9876_5432_1234_5671);
    let mut r = Random(seed ^ (group as u64) << 8);
    let (shared, mut engine) = how.start();
    if !shared.translates() {
        eprintln!("SKIPPED: this processor cannot run translated code");
        return;
    }
    let mut code = Code::new();
    let mut buffer = vec![0u8; 4096 + 64];
    let start = (buffer.as_ptr() as u64).next_multiple_of(64);
    let mut wrong = std::collections::BTreeMap::<String, (usize, String)>::new();
    let mut at = 0;
    for _ in 0..count {
        let (raw, inst) = good_instruction(&mut r, group);
        if at + 2 > code.memory.len() {
            shared.invalidate(0..u64::MAX);
            code = Code::new();
            at = 0;
        }
        let pc = code.put(at, &[raw]);
        at += 2;
        for _ in 0..3 {
            let mut a = r.state();
            a.pc = pc;
            if group == Group::Memory {
                let mut fill = Random(r.next() | 1);
                for b in buffer.as_chunks_mut::<8>().0 {
                    b.copy_from_slice(&fill.integer().to_le_bytes());
                }
                aim(&mut r, &mut a, &inst, start);
            }
            let before = a.clone();
            let content = buffer.clone();
            let mut b = a.clone();
            interpret(&mut a, 3);
            let result = buffer.clone();
            buffer.copy_from_slice(&content);
            translate(&shared, &mut engine, &mut b);
            if let Some(double) = is_fused(&inst) {
                let flush = cfg!(target_arch = "x86_64") && before.fpcr >> 24 & 1 != 0;
                for v in 0..32 {
                    if close(a.v[v], b.v[v], double, flush) {
                        b.v[v] = a.v[v];
                    }
                }
            }
            let lenient =
                if compares(&inst) || is_fused(&inst).is_some() { LENIENT | INVALID } else { LENIENT };
            a.fpsr &= !lenient;
            b.fpsr &= !lenient;
            let mut text = difference(&a, &b).unwrap_or_default();
            if group == Group::Memory && buffer != result {
                text += "  memory differs\n";
            }
            if a.pc != b.pc {
                text += &format!("  pc {:x} but {:x}\n", a.pc, b.pc);
            }
            if !text.is_empty() {
                let e = wrong.entry(kind_of(&inst)).or_insert_with(|| {
                    (
                        0,
                        format!(
                            "{raw:08x} {inst:?}\n{}interpreted but translated:\n{text}",
                            describe(&before, raw)
                        ),
                    )
                });
                e.0 += 1;
            }
        }
    }
    if !wrong.is_empty() {
        let mut out = String::new();
        for (kind, (n, text)) in wrong.iter().take(12) {
            out += &format!("--- {kind}: {n} times\n{text}");
        }
        panic!("{how:?}: {} kinds of instructions differ: {:?}\n{out}", wrong.len(), wrong.keys());
    }
}

#[test]
fn integer_singles() {
    singles(Group::Integer, 40_000);
}

#[test]
fn memory_singles() {
    singles(Group::Memory, 25_000);
}

#[test]
fn float_singles() {
    singles(Group::Float, 40_000);
}

#[test]
fn vector_singles() {
    singles(Group::Vector, 80_000);
}

/// Registers with fixed jobs in random programs: an index, the address of the buffer, and the counter of the loop.
const INDEX: u32 = 26;
const BASE: u32 = 27;
const COUNTER: u32 = 28;

/// A program with jumps forward and one loop around everything.
fn program(r: &mut Random) -> Vec<u32> {
    let len = 2 + r.below(40) as usize;
    let mut all: Vec<u32> = vec![];
    while all.len() < len {
        if r.below(6) == 0 {
            // A jump over some instructions, where all of its targets are inside.
            let skip = 1 + r.below(6) as u32;
            let register = r.below(26) as u32;
            all.push(match r.below(4) {
                0 | 1 => 0x5400_0000 | (skip + 1) << 5 | r.below(14) as u32,
                2 => 0x3400_0000 | (r.next() as u32 & 0x8100_0000) | (skip + 1) << 5 | register,
                _ => 0x3600_0000 | (r.next() as u32 & 0x81f8_0000) & 0x8178_0000 | (skip + 1) << 5 | register,
            });
            continue;
        }
        let group =
            [Group::Integer, Group::Integer, Group::Memory, Group::Float, Group::Vector][r.below(5) as usize];
        let (raw, inst) = good_instruction(r, group);
        let mut raw = raw;
        if let Some((_, index)) = address_registers(&inst) {
            if matches!(inst, Inst::Cache { .. }) {
                continue;
            }
            raw = raw & !(31 << 5) | BASE << 5;
            if index.is_some() {
                raw = raw & !(31 << 16) | INDEX << 16;
            }
        }
        let inst = bareapk_native::a64::decode::decode(raw);
        if unfit(raw, &inst) || is_fused(&inst).is_some() {
            continue;
        }
        // The base may move, but nothing may be loaded into it. With another base only a load would still write it.
        let other = Uses::of(&bareapk_native::a64::decode::decode(raw & !(31 << 5) | 29 << 5));
        if address_registers(&inst).is_some() && other.writes >> BASE & 1 != 0 {
            continue;
        }
        let u = Uses::of(&inst);
        let allowed = if address_registers(&inst).is_some() { 1 << BASE } else { 0 };
        if u.writes & (1 << 25 | 1 << INDEX | 1 << BASE | 1 << COUNTER) & !allowed != 0 || u.writes >> 31 != 0
        {
            continue;
        }
        all.push(raw);
    }
    for i in 0..all.len() {
        // Jumps that would leave the program go to its last instruction.
        if all[i] >> 25 & 0x3f == 0x2a || matches!(all[i] >> 25 & 0x3f, 0x1a | 0x1b) {
            let skip = all[i] >> 5 & 0x3fff;
            let most = (all.len() - i) as u32;
            if skip > most {
                all[i] = all[i] & !(0x3fff << 5) | most << 5;
            }
        }
    }
    // The base goes back to the middle of the buffer at each turn, and the counter counts down.
    let back = all.len() as u32 + 3;
    let mut out = vec![0xaa19_03e0 | BASE];
    out[0] = 0xaa00_03e0 | 25 << 16 | BASE;
    out.extend(all);
    out.push(0xf100_0400 | COUNTER << 5 | COUNTER);
    out.push(0x5400_0001 | ((-(back as i32 - 1)) as u32 & 0x7_ffff) << 5);
    out
}

#[test]
fn random_programs() {
    run_programs(Form::Of(How::Best));
}

#[test]
fn random_programs_without_signals() {
    run_programs(Form::WithoutSignals);
}

#[test]
fn random_programs_on_older_processors() {
    run_programs(Form::Of(How::Old));
}

fn run_programs(how: Form) {
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x1357_9bdf_0246_8ace);
    let count: usize = std::env::var("PROGRAMS").ok().and_then(|s| s.parse().ok()).unwrap_or(6000);
    let mut r = Random(seed);
    let (shared, mut engine) = how.start();
    if !shared.translates() {
        eprintln!("SKIPPED: this processor cannot run translated code");
        return;
    }
    let mut code = Code::new();
    let mut at = 0;
    let mut buffer = vec![0u8; BUFFER];
    let mut skipped = 0;
    for n in 0..count {
        let p = program(&mut r);
        if at + p.len() + 1 > code.memory.len() {
            shared.invalidate(0..u64::MAX);
            code = Code::new();
            at = 0;
        }
        let pc = code.put(at, &p);
        at += p.len() + 1;
        let mut a = r.state();
        a.pc = pc;
        // Register 25 keeps the middle of the buffer. The first instruction copies it, because the copy moves.
        a.x[25] = (buffer.as_ptr() as u64 + BUFFER as u64 * 3 / 8) & !63;
        a.x[INDEX as usize] = 8 * r.below(8);
        a.x[COUNTER as usize] = 1 + r.below(5);
        let mut fill = Random(r.next() | 1);
        for b in buffer.as_chunks_mut::<8>().0 {
            b.copy_from_slice(&fill.next().to_le_bytes());
        }
        let before = a.clone();
        let content = buffer.clone();
        let mut b = a.clone();
        bareapk_os::fault::install();
        let mut aligned = true;
        // SAFETY: the interpreter owns nothing across an access to guest memory.
        let r = unsafe { bareapk_os::fault::guard(|| aligned = interpret(&mut a, 2000)) };
        if let Err(f) = r {
            let mut out = format!(
                "program {n} faults in the interpreter at {:x}, buffer {:p}: {f:x?}\n",
                a.pc,
                buffer.as_ptr()
            );
            for (i, raw) in p.iter().enumerate() {
                let here = if pc + 4 * i as u64 == a.pc { ">" } else { " " };
                out += &format!("{here} {i:2}: {raw:08x} {:?}\n", bareapk_native::a64::decode::decode(*raw));
            }
            panic!("{out}{}", describe(&a, p[((a.pc - pc) / 4) as usize]));
        }
        let result = buffer.clone();
        buffer.copy_from_slice(&content);
        if !aligned {
            skipped += 1;
            continue;
        }
        translate(&shared, &mut engine, &mut b);
        a.fpsr &= !(LENIENT | INVALID);
        b.fpsr &= !(LENIENT | INVALID);
        let mut text = difference(&a, &b).unwrap_or_default();
        if buffer != result {
            let i = buffer.iter().zip(&result).position(|(x, y)| x != y).unwrap_or(0);
            text += &format!("  memory differs at {:x}\n", buffer.as_ptr() as usize + i);
        }
        if !text.is_empty() {
            let mut out = format!("program {n} differs\n");
            for (i, raw) in p.iter().enumerate() {
                out += &format!("  {i:2}: {raw:08x} {:?}\n", bareapk_native::a64::decode::decode(*raw));
            }
            let shorter = reduce(&p, &before, &content, &mut buffer, how);
            panic!("{out}interpreted but translated:\n{text}\nshortest prefix that differs: {shorter}");
        }
    }
    assert!(skipped * 20 < count, "{skipped} of {count} programs had a misaligned access");
}

/// Runs prefixes of a program without its loop, to find the first instruction after which the engines differ.
fn reduce(p: &[u32], state: &Cpu, content: &[u8], buffer: &mut [u8], how: Form) -> String {
    let body = &p[..p.len() - 2];
    for len in 1..=body.len() {
        let (shared, mut engine) = how.start();
        let mut code = Code::new();
        // Jumps behind the end reach one of the many `BRK`.
        let pc = code.put(0, &body[..len]);
        let mut a = state.clone();
        a.pc = pc;
        let mut b = a.clone();
        buffer.copy_from_slice(content);
        if !interpret(&mut a, 200) {
            continue;
        }
        let result = buffer.to_vec();
        buffer.copy_from_slice(content);
        translate(&shared, &mut engine, &mut b);
        a.fpsr &= !(LENIENT | INVALID);
        b.fpsr &= !(LENIENT | INVALID);
        let mut text = difference(&a, &b).unwrap_or_default();
        if let Some(i) = (0..buffer.len()).find(|&i| buffer[i] != result[i]) {
            let end = (i + 16).min(buffer.len());
            let at = (buffer.as_ptr() as u64 + i as u64).wrapping_sub(state.x[25]) as i64;
            text += &format!("  x25 + {at}: {:02x?} but {:02x?}\n", &result[i..end], &buffer[i..end]);
        }
        if !text.is_empty() {
            let raw = body[len - 1];
            return format!("{len}, {raw:08x} {:?}\n{text}", bareapk_native::a64::decode::decode(raw));
        }
    }
    "none without the loop".into()
}

/// Compilers move a comparison into a small function, and use its flags after the return. Calls pass flags too.
#[test]
fn flags_pass_calls() {
    let main = [
        0xaa1e03f3u32, // mov x19, x30
        0xeb01001f,    // cmp x0, x1
        0x94000007,    // bl f
        0x9a9f17e2,    // cset x2, eq
        0x9a9f27e3,    // cset x3, cc
        0x10000085,    // adr x5, g
        0xd63f00a0,    // blr x5
        0x9a9fa7e4,    // cset x4, lt
        END,
        // g: add x8, x0, #1; cmp x8, x1; ret
        0x91000408,
        0xeb01011f,
        0xd65f03c0,
    ];
    let (f, g) = (9, 12);
    let mut p = main.to_vec();
    // f: cset x6, hi; cmp x1, x0; ret
    p.splice(f..f, [0x9a9f97e6, 0xeb00003f, 0xd65f03c0]);
    p[5] = 0x10000005 | ((g - 5) as u32) << 5;
    let (shared, mut engine) = (Shared::default(), Engine::default());
    let mut code = Code::new();
    let pc = code.put(0, &p);
    for (x, y) in [(1, 1), (1, 2), (2, 1), (0, u64::MAX), (u64::MAX, 0), (1 << 63, 1)] {
        let mut a = Cpu::default();
        (a.pc, a.x[0], a.x[1]) = (pc, x, y);
        let mut b = a.clone();
        assert!(interpret(&mut a, 200));
        for at in [0, 3, 7, f, g] {
            engine.heat(&shared, &b, pc + 4 * at as u64);
        }
        translate(&shared, &mut engine, &mut b);
        assert_eq!(difference(&a, &b), None, "{x:x} and {y:x}");
        assert_eq!((a.x[2], a.x[3], a.x[6]), ((x == y) as u64, (y < x) as u64, (x > y) as u64));
    }
}

/// Infinite times zero faults. The interpreter then takes the lane from a register that is the target too.
#[test]
fn an_operand_outlives_a_fault() {
    // `fmul v4.4s, v26.4s, v4.s[2]`, `subs x28, x28, #1` and `b.ne` to the start: in a loop, the numbers stay in registers of the
    // host.
    let p = [0x4f84_9b44u32, 0xf100_079c, 0x54ff_ffc1, END];
    for how in [How::Best, How::Old] {
        let (shared, mut engine) = (Shared::new(0..0, bareapk_native::Abi::Arm64, how), Engine::default());
        if !shared.translates() {
            eprintln!("SKIPPED: this processor cannot run translated code");
            return;
        }
        let mut code = Code::new();
        let mut a = Cpu::default();
        (a.pc, a.x[COUNTER as usize]) = (code.put(0, &p), 2);
        // From the lowest lane: 2, infinite, 3 and -1. The factor in the third lane is zero.
        a.v[26] = 0xbf80_0000_4040_0000_7f80_0000_4000_0000;
        a.v[4] = 0x4000_0000_0000_0000_4040_0000_4080_0000;
        let mut b = a.clone();
        assert!(interpret(&mut a, 200));
        translate(&shared, &mut engine, &mut b);
        a.fpsr &= !(LENIENT | INVALID);
        b.fpsr &= !(LENIENT | INVALID);
        assert_eq!(difference(&a, &b), None, "{how:?}: interpreted but translated");
        assert_eq!(a.v[4], 0x8000_0000_0000_0000_7fc0_0000_0000_0000, "{:x}", a.v[4]);
    }
}
