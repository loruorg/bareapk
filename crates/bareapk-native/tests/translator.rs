//! The translator against the interpreter: single instructions and random programs.

#![cfg(target_arch = "x86_64")]

mod common;

use bareapk_native::a64::cpu::{Cpu, Stop};
use bareapk_native::a64::engine::{Engine, Shared};
use bareapk_native::a64::inst::*;
use bareapk_native::a64::interp::{Flow, step};
use bareapk_native::a64::uses::Uses;
use common::*;

/// `BRK #7`, which ends a program.
const END: u32 = 0xd420_00e0;
/// Offsets reach 64 KB forward, and the base moves by up to 1 KB with each instruction.
const BUFFER: usize = 1 << 18;

/// Flags whose moment differs between the two: inexact and underflow at the border, and denormal operands.
const LENIENT: u32 = 0x10 | 0x08 | 0x80;
/// "Invalid" after a comparison with a quiet NaN is missing in translated code.
const INVALID: u32 = 1;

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

/// Writes the machine code of one instruction to a file: `RAW=2eb7d7e1 FILE=/tmp/x cargo test dump -- --ignored`.
#[test]
#[ignore = "a tool"]
fn dump() {
    use bareapk_native::a64::region::Region;
    use bareapk_native::a64::x64::{Consts, Runtime, translate};
    let raw = u32::from_str_radix(&std::env::var("RAW").unwrap(), 16).unwrap();
    let mut code = Code::new();
    let pc = code.put(0, &[raw]);
    let r = Region::build(pc, [0; 2], |_| true);
    let mut room = vec![0u8; 8192];
    // SAFETY: the room is larger than the constants.
    let (consts, _) = unsafe { Consts::write(room.as_mut_ptr()) };
    let default_nan = std::env::var_os("DN").is_some();
    let base = room.as_ptr() as u64 + 4096;
    let t =
        translate(&r, base, Runtime { no_registers: false, default_nan, leave: base, helper: base }, &consts);
    std::fs::write(std::env::var("FILE").unwrap(), t.code).unwrap();
}

/// Both lanes are a NaN: which one comes out of a fused operation with several is not fixed between the engines.
fn same_nans(a: u128, b: u128, double: bool) -> bool {
    let (size, lanes) = if double { (64, 2) } else { (32, 4) };
    (0..lanes).all(|i| {
        let (x, y) = ((a >> (i * size)) as u64, (b >> (i * size)) as u64);
        if double {
            x == y || (f64::from_bits(x).is_nan() && f64::from_bits(y).is_nan())
        } else {
            x as u32 == y as u32 || (f32::from_bits(x as u32).is_nan() && f32::from_bits(y as u32).is_nan())
        }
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

fn singles(group: Group, count: usize) {
    std::thread::scope(|s| {
        s.spawn(|| singles_with(group, count, false));
        s.spawn(|| singles_with(group, count, true));
    });
}

/// With `no_registers`, every operand of the translation is in memory.
fn singles_with(group: Group, count: usize, no_registers: bool) {
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x9876_5432_1234_5671);
    let mut r = Random(seed ^ (group as u64) << 8);
    let (shared, mut engine) = (Shared::new(no_registers), Engine::default());
    if !shared.code.is_on() {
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
                for v in 0..32 {
                    if same_nans(a.v[v], b.v[v], double) {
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
        panic!(
            "no registers: {no_registers}, {} kinds of instructions differ: {:?}\n{out}",
            wrong.len(),
            wrong.keys()
        );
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
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x1357_9bdf_0246_8ace);
    let count: usize = std::env::var("PROGRAMS").ok().and_then(|s| s.parse().ok()).unwrap_or(6000);
    let mut r = Random(seed);
    let (shared, mut engine) = (Shared::default(), Engine::default());
    if !shared.code.is_on() {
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
            let shorter = reduce(&p, &before, &content, &mut buffer);
            panic!("{out}interpreted but translated:\n{text}\nshortest prefix that differs: {shorter}");
        }
    }
    assert!(skipped * 20 < count, "{skipped} of {count} programs had a misaligned access");
}

/// Runs prefixes of a program without its loop, to find the first instruction after which the engines differ.
fn reduce(p: &[u32], state: &Cpu, content: &[u8], buffer: &mut [u8]) -> String {
    let body = &p[..p.len() - 2];
    for len in 1..=body.len() {
        let (shared, mut engine) = (Shared::default(), Engine::default());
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
        let text = difference(&a, &b).unwrap_or_default();
        if !text.is_empty() || result != *buffer {
            let raw = body[len - 1];
            return format!("{len}, {raw:08x} {:?}\n{text}", bareapk_native::a64::decode::decode(raw));
        }
    }
    "none without the loop".into()
}
