//! Expanded code against the processor of the host, instruction by instruction, and the interpreter against the translator.

use super::decode::decode;
use super::flags::{ALL, C, O, P, PLACES, S, Z};
use crate::a64::engine::{Engine, How, Shared};
use crate::abi::Abi;
use crate::cpu::{Cpu, Stop};

const RAX: usize = 0;
const RDX: usize = 2;
const RBX: usize = 3;
const RSP: usize = 4;
const RSI: usize = 6;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
const RDI: usize = 7;
const COUNTER: usize = 8;
const INDEX: usize = 9;
const BUFFER: usize = 4096;
const CODE: usize = 1 << 20;
/// The registers of MMX, and their offset in the state that the processor stores.
const OLDER: std::ops::Range<usize> = 24..32;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
const OLDER_AT: usize = 32;

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, n: u32) -> u32 {
        (self.next() >> 33) as u32 % n
    }

    /// Small numbers and those at the ends, where flags change.
    pub fn value(&mut self) -> u64 {
        let v = self.next();
        let v =
            [v, v & 0xff, v % 3, u64::MAX - v % 3, 0x7fff_fffe + v % 4, (1 << 63) + v % 3 - 1, v & 0xffff];
        v[self.below(7) as usize]
    }
}

/// An instruction: bytes before its number, the number, what follows, and the flags that the processor does not define.
#[derive(Clone, Copy)]
pub struct Form {
    pub prefix: &'static [u8],
    pub code: &'static [u8],
    /// The part of the second byte that belongs to the number, when there is one.
    group: Option<u8>,
    constant: u8,
    pub undefined: u8,
    /// Operands of 16 and 64 bits exist.
    sizes: bool,
}

const fn form(prefix: &'static [u8], code: &'static [u8], constant: u8) -> Form {
    Form { prefix, code, group: None, constant, undefined: 0, sizes: false }
}

const fn sized(code: &'static [u8], constant: u8, undefined: u8) -> Form {
    Form { prefix: &[], code, group: None, constant, undefined, sizes: true }
}

const fn group(code: &'static [u8], group: u8, constant: u8, undefined: u8) -> Form {
    Form { prefix: &[], code, group: Some(group), constant, undefined, sizes: true }
}

/// Instructions for general registers. 4 as the size of a constant means 2 with operands of 16 bits.
pub fn integers() -> Vec<Form> {
    let mut all = vec![];
    for op in 0..8u8 {
        for low in 0..4 {
            let code: &'static [u8] = Box::leak(Box::new([op << 3 | low]));
            all.push(sized(code, 0, 0));
        }
        all.extend([group(&[0x80], op, 1, 0), group(&[0x81], op, 4, 0), group(&[0x83], op, 1, 0)]);
    }
    // The overflow has a meaning only for shifts by one bit.
    for op in 0..8 {
        all.extend([group(&[0xc0], op, 1, O), group(&[0xc1], op, 1, O), group(&[0xd2], op, 0, O)]);
        all.extend([group(&[0xd3], op, 0, O), group(&[0xd0], op, 0, 0), group(&[0xd1], op, 0, 0)]);
    }
    all.extend([sized(&[0x84], 0, 0), sized(&[0x85], 0, 0), sized(&[0x86], 0, 0), sized(&[0x87], 0, 0)]);
    all.extend([sized(&[0x88], 0, 0), sized(&[0x89], 0, 0), sized(&[0x8a], 0, 0), sized(&[0x8b], 0, 0)]);
    all.extend([sized(&[0x8d], 0, 0), sized(&[0x63], 0, 0)]);
    all.extend([
        sized(&[0x69], 4, S | Z | P),
        sized(&[0x6b], 1, S | Z | P),
        sized(&[0x0f, 0xaf], 0, S | Z | P),
    ]);
    for op in 0..2 {
        all.extend([group(&[0xfe], op, 0, 0), group(&[0xff], op, 0, 0)]);
    }
    all.extend([group(&[0xc6], 0, 1, 0), group(&[0xc7], 0, 4, 0)]);
    all.extend([group(&[0xf6], 0, 1, 0), group(&[0xf7], 0, 4, 0)]);
    for op in 2..8 {
        let undefined = [0, 0, S | Z | P, S | Z | P, ALL, ALL][op as usize - 2];
        all.extend([group(&[0xf6], op, 0, undefined), group(&[0xf7], op, 0, undefined)]);
    }
    for cc in 0..16u8 {
        all.push(sized(Box::leak(Box::new([0x0f, 0x40 | cc])), 0, 0));
        all.push(sized(Box::leak(Box::new([0x0f, 0x90 | cc])), 0, 0));
    }
    let bits = O | S | P;
    all.extend([sized(&[0x0f, 0xa3], 0, bits), sized(&[0x0f, 0xab], 0, bits), sized(&[0x0f, 0xb3], 0, bits)]);
    all.push(sized(&[0x0f, 0xbb], 0, bits));
    for op in 4..8 {
        all.push(group(&[0x0f, 0xba], op, 1, bits));
    }
    // With 16 bits, more than all of them can go, and then nothing is defined.
    all.extend(
        [form(&[], &[0x0f, 0xa4], 1), form(&[], &[0x0f, 0xac], 1)].map(|f| Form { undefined: O, ..f }),
    );
    all.extend(
        [form(&[], &[0x0f, 0xa5], 0), form(&[], &[0x0f, 0xad], 0)].map(|f| Form { undefined: O, ..f }),
    );
    all.extend([sized(&[0x0f, 0xb0], 0, 0), sized(&[0x0f, 0xb1], 0, 0)]);
    all.extend([sized(&[0x0f, 0xc0], 0, 0), sized(&[0x0f, 0xc1], 0, 0)]);
    all.extend([sized(&[0x0f, 0xb6], 0, 0), sized(&[0x0f, 0xb7], 0, 0)]);
    all.extend([sized(&[0x0f, 0xbe], 0, 0), sized(&[0x0f, 0xbf], 0, 0)]);
    all.extend([sized(&[0x0f, 0xbc], 0, C | O | S | P), sized(&[0x0f, 0xbd], 0, C | O | S | P)]);
    all.push(Form { prefix: &[0xf3], ..sized(&[0x0f, 0xb8], 0, 0) });
    all.push(Form { prefix: &[0xf2], ..sized(&[0x0f, 0x38, 0xf1], 0, 0) });
    all.push(form(&[0xf2], &[0x0f, 0x38, 0xf0], 0));
    all.push(group(&[0x0f, 0xc7], 1, 0, 0));
    all
}

/// Instructions for vector registers.
pub fn vectors() -> Vec<Form> {
    let mut all = vec![];
    let mut add = |prefix: &'static [u8], code: &[u8], constant: u8| {
        all.push(form(prefix, Box::leak(code.to_vec().into_boxed_slice()), constant));
    };
    let every: [&'static [u8]; 4] = [&[], &[0x66], &[0xf3], &[0xf2]];
    for p in every {
        for c in [0x10, 0x11, 0x12, 0x51, 0x58, 0x59, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0xe6, 0x16] {
            add(p, &[0x0f, c], 0);
        }
        add(p, &[0x0f, 0xc2], 1);
    }
    for p in [&every[0], &every[1]] {
        for c in [0x13, 0x14, 0x15, 0x17, 0x28, 0x29, 0x2e, 0x2f, 0x50, 0x54, 0x55, 0x56, 0x57] {
            add(p, &[0x0f, c], 0);
        }
        add(p, &[0x0f, 0xc6], 1);
    }
    for p in [&every[2], &every[3]] {
        for c in [0x2a, 0x2c, 0x2d] {
            add(p, &[0x0f, c], 0);
        }
    }
    let p: &'static [u8] = &[0x66];
    for c in (0x60..=0x6f).chain(0x74..=0x76).chain(0xd1..=0xef).chain(0xf1..=0xf6).chain(0xf8..=0xfe) {
        if !matches!(c, 0xe6 | 0xe7) {
            add(p, &[0x0f, c], 0);
        }
    }
    for c in [0x7e, 0x7f, 0x7c, 0x7d, 0xd0, 0xe7, 0xf7] {
        add(p, &[0x0f, c], 0);
    }
    for c in [0x6f, 0x7e, 0x7f] {
        add(&[0xf3], &[0x0f, c], 0);
    }
    for c in [0x7c, 0x7d, 0xd0, 0xf0] {
        add(&[0xf2], &[0x0f, c], 0);
    }
    for p in [&[0x66][..], &[0xf3], &[0xf2]] {
        add(p, &[0x0f, 0x70], 1);
    }
    for c in [0x71, 0x72, 0x73, 0xc4, 0xc5] {
        add(p, &[0x0f, c], 1);
    }
    for c in
        (0..=0x0b).chain([0x10, 0x14, 0x15, 0x17, 0x1c, 0x1d, 0x1e]).chain(0x20..=0x25).chain(0x28..=0x2b)
    {
        add(p, &[0x0f, 0x38, c], 0);
    }
    for c in (0x30..=0x35).chain(0x37..=0x41).chain(0xdb..=0xdf) {
        add(p, &[0x0f, 0x38, c], 0);
    }
    for c in (0x08..=0x0f).chain(0x14..=0x17).chain(0x20..=0x22).chain(0x40..=0x42).chain([0x44, 0xdf]) {
        add(p, &[0x0f, 0x3a, c], 1);
    }
    for c in 0x60..=0x63 {
        add(p, &[0x0f, 0x3a, c], 1);
    }
    all
}

/// Instructions of MMX, and those of SSE that use its registers.
fn older() -> Vec<Form> {
    let mut all = vec![];
    let mut add = |prefix: &'static [u8], code: &[u8], constant: u8| {
        all.push(form(prefix, Box::leak(code.to_vec().into_boxed_slice()), constant));
    };
    for c in (0x60..=0x6b).chain([0x6e, 0x6f]).chain(0x74..=0x76).chain([0x7e, 0x7f]).chain(0xd1..=0xd5) {
        add(&[], &[0x0f, c], 0);
    }
    for c in (0xd7..=0xe5).chain(0xe7..=0xef).chain(0xf1..=0xfe) {
        add(&[], &[0x0f, c], 0);
    }
    for c in [0x70, 0x71, 0x72, 0x73, 0xc4, 0xc5] {
        add(&[], &[0x0f, c], 1);
    }
    for c in (0..=0x0b).chain(0x1c..=0x1e) {
        add(&[], &[0x0f, 0x38, c], 0);
    }
    add(&[], &[0x0f, 0x3a, 0x0f], 1);
    for c in [0x2a, 0x2c, 0x2d] {
        add(&[], &[0x0f, c], 0);
        add(&[0x66], &[0x0f, c], 0);
    }
    add(&[0xf3], &[0x0f, 0xd6], 0);
    add(&[0xf2], &[0x0f, 0xd6], 0);
    all
}

/// The bytes of an instruction with random operands. Memory is around `rsi`, with an index in `r9`.
pub fn instruction(r: &mut Random, f: &Form, keep: bool) -> Vec<u8> {
    let mut out = vec![];
    let small = f.sizes && r.below(5) == 0;
    if small {
        out.push(0x66);
    }
    out.extend(f.prefix);
    let mut register = || loop {
        let v = r.below(16) as u8;
        // In a program, these must stay.
        if !matches!(v as usize, RSP | RSI | COUNTER | INDEX) || !keep && v as usize != RSP {
            return v;
        }
    };
    let (mut reg, rm) = (register(), register());
    if let Some(g) = f.group {
        reg = g;
    }
    let in_memory = r.below(3) == 0;
    // The number of a bit in a register can lead far away from the operand.
    if in_memory && matches!(f.code, [0x0f, 0xa3 | 0xab | 0xb3 | 0xbb]) {
        reg = INDEX as u8;
    }
    let wide = !small && r.below(2) == 0;
    let mut rex = 0x40 | (wide as u8) << 3 | (reg >> 3) << 2;
    let mut tail = vec![];
    if in_memory {
        let disp = (r.below(128) as i32 - 64) as i8 as u8;
        if r.below(2) == 0 {
            tail.extend([0x40 | (reg & 7) << 3 | RSI as u8, disp]);
        } else {
            rex |= 2;
            tail.extend([0x44 | (reg & 7) << 3, (r.below(4) as u8) << 6 | 1 << 3 | RSI as u8, disp]);
        }
    } else {
        rex |= rm >> 3;
        tail.push(0xc0 | (reg & 7) << 3 | rm & 7);
    }
    if rex != 0x40 || r.below(2) == 0 {
        out.push(rex);
    }
    out.extend(f.code);
    out.extend(tail);
    let count = if f.constant == 4 && small { 2 } else { f.constant };
    let v = r.value();
    out.extend(&v.to_le_bytes()[..count as usize]);
    out
}

/// Memory for code and data.
struct Memory {
    at: *mut u8,
    used: usize,
}

impl Memory {
    fn new() -> Memory {
        let layout = std::alloc::Layout::from_size_align(CODE + BUFFER, 4096).unwrap();
        // SAFETY: the size is not zero.
        let at = unsafe { std::alloc::alloc_zeroed(layout) };
        #[cfg(unix)]
        // SAFETY: the pages belong to this allocation, which lives until the end of the test.
        unsafe {
            libc::mprotect(at.cast(), CODE, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC)
        };
        bareapk_os::fault::install();
        Memory { at, used: 0 }
    }

    fn put(&mut self, code: &[u8], engines: &[&Shared]) -> u64 {
        if self.used + code.len() + 16 > CODE {
            self.used = 0;
            engines.iter().for_each(|e| e.invalidate(self.at as u64..(self.at as usize + CODE) as u64));
        }
        // SAFETY: the bytes lie in the part for code.
        let to = unsafe { self.at.add(self.used) };
        // SAFETY: as above.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), to, code.len()) };
        self.used += code.len().next_multiple_of(16);
        to as u64
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: nothing else has a reference to this part.
        unsafe { std::slice::from_raw_parts_mut(self.at.add(CODE), BUFFER) }
    }

    fn fill(&mut self, r: &mut Random) -> Vec<u8> {
        let all: Vec<u8> = (0..BUFFER / 4).flat_map(|_| number(r).to_le_bytes()).collect();
        self.buffer().copy_from_slice(&all);
        all
    }
}

/// Often a plain number with a point.
fn number(r: &mut Random) -> u32 {
    match r.below(4) {
        0 => r.next() as u32,
        1 => 0,
        _ => ((r.below(4001) as f32 - 2000.0) / 16.0).to_bits(),
    }
}

fn state(r: &mut Random, memory: &Memory) -> Cpu {
    let mut c = Cpu::default();
    c.x[..16].iter_mut().for_each(|x| *x = r.value());
    let buffer = memory.at as u64 + CODE as u64;
    (c.x[RSP], c.x[RSI]) = (buffer + 3072, buffer + 1024);
    (c.x[INDEX], c.x[COUNTER]) = (r.below(32) as u64, 1 + r.below(4) as u64);
    c.host_flags = (r.next() as u32) & 0x8c5 | 0x202;
    for v in &mut c.v[..16] {
        *v = (0..4).fold(0, |v, k| v | (number(r) as u128) << (32 * k));
    }
    for v in &mut c.v[OLDER] {
        *v = r.value() as u128;
    }
    c
}

/// The flags of the register as a set.
fn flags(v: u32) -> u8 {
    PLACES.iter().filter(|(_, at)| v >> at & 1 != 0).fold(0, |f, (flag, _)| f | flag)
}

/// Equal, or both are no number: whether such a result has a sign is not the same on all processors.
fn close(a: u128, b: u128) -> bool {
    let doubles = (0..2).all(|k| {
        let [x, y] = [a, b].map(|v| (v >> (64 * k)) as u64);
        x == y || f64::from_bits(x).is_nan() && f64::from_bits(y).is_nan()
    });
    let floats = (0..4).all(|k| {
        let [x, y] = [a, b].map(|v| (v >> (32 * k)) as u32);
        x == y || f32::from_bits(x).is_nan() && f32::from_bits(y).is_nan()
    });
    doubles || floats
}

fn difference(a: &Cpu, b: &Cpu, undefined: u8) -> String {
    let mut out = String::new();
    for i in 0..16 {
        if a.x[i] != b.x[i] {
            out += &format!("  r{i}: {:x} {:x}\n", a.x[i], b.x[i]);
        }
        if !close(a.v[i], b.v[i]) {
            out += &format!("  xmm{i}: {:032x} {:032x}\n", a.v[i], b.v[i]);
        }
    }
    for i in OLDER.filter(|i| a.v[*i] != b.v[*i]) {
        out += &format!("  mm{}: {:x} {:x}\n", i - OLDER.start, a.v[i], b.v[i]);
    }
    let (f, g) = (flags(a.host_flags) & !undefined, flags(b.host_flags) & !undefined);
    if f != g {
        out += &format!("  flags: {f:05b} {g:05b} (overflow, sign, zero, parity, carry)\n");
    }
    out
}

/// Runs to the instruction at `end`, which does not exist. `None` when something else has stopped the program.
fn finish(e: &mut Engine, shared: &Shared, c: &mut Cpu, end: u64) -> Option<()> {
    for _ in 0..1000 {
        match e.run(c, shared, 100, &|_| true) {
            Ok(Stop::Budget) => {}
            stop => return (matches!(stop, Ok(Stop::Undefined)) && c.pc == end).then_some(()),
        }
    }
    None
}

/// `ud2`.
pub const END: [u8; 2] = [0x0f, 0x0b];

fn engines() -> Option<[(Shared, Engine); 2]> {
    let slow = Shared::new(0..0, Abi::X86_64, How::Best);
    slow.interpret_only();
    let fast = Shared::new(0..0, Abi::X86_64, How::Best);
    fast.translate_all();
    if !fast.translates() {
        eprintln!("SKIPPED: this processor cannot run translated code");
        return None;
    }
    Some([(slow, Engine::default()), (fast, Engine::default())])
}

/// The processor of the host.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn run_directly(e: &mut super::direct::Engine, c: &mut Cpu, end: u64) -> Option<()> {
    const REGISTERS: usize = 160;
    let state = e.extended(c);
    // Both older parts of the state count.
    state[512] |= 3;
    for (to, v) in state[REGISTERS..].as_chunks_mut::<16>().0.iter_mut().zip(&c.v[..16]) {
        *to = v.to_le_bytes();
    }
    for (to, v) in state[OLDER_AT..].as_chunks_mut::<16>().0.iter_mut().zip(&c.v[OLDER]) {
        *to = (v | 0xffff << 64).to_le_bytes();
    }
    let stop = e.run(c);
    let state = e.extended(c);
    for (v, from) in c.v[OLDER].iter_mut().zip(state[OLDER_AT..].as_chunks::<16>().0) {
        *v = u128::from_le_bytes(*from) as u64 as u128;
    }
    for (v, from) in c.v[..16].iter_mut().zip(state[REGISTERS..].as_chunks::<16>().0) {
        *v = u128::from_le_bytes(*from);
    }
    let is_end = match stop {
        Err(f) => f.kind == bareapk_os::fault::Kind::Illegal && c.pc == end,
        Ok(stop) => stop == Stop::Undefined && c.pc == end,
    };
    is_end.then_some(())
}

/// Compares single instructions, and returns those that the processor never took.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn singles(forms: &[Form], seed: u64, count: usize) -> Vec<String> {
    let mut absent = vec![];
    if !super::is_direct() {
        eprintln!("SKIPPED: this kernel does not run guests directly");
        return absent;
    }
    let mut r = Random(std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(seed));
    let Some(mut engines) = engines() else { return absent };
    let (mut memory, mut direct) = (Memory::new(), super::direct::Engine::new());
    let mut wrong = std::collections::BTreeMap::new();
    let mut good = 0;
    for f in forms {
        let before = good;
        for _ in 0..count {
            let mut code = instruction(&mut r, f, false);
            let i = decode(&code, 0);
            code.extend(END);
            let pc = memory.put(&code, &[&engines[0].0, &engines[1].0]);
            let end = pc + code.len() as u64 - 2;
            let mut first = state(&mut r, &memory);
            first.pc = pc;
            // The one instruction that writes where a register says.
            if let [0x0f, 0xf7] = f.code {
                first.x[RDI] = first.x[RSI] + r.below(64) as u64;
            }
            let content = memory.fill(&mut r);
            let mut a = first.clone();
            // Instructions that do not exist, and quotients without room.
            if run_directly(&mut direct, &mut a, end).is_none() {
                continue;
            }
            good += 1;
            let result = memory.buffer().to_vec();
            for (n, (shared, engine)) in engines.iter_mut().enumerate() {
                memory.buffer().copy_from_slice(&content);
                let mut b = first.clone();
                let mut text = match finish(engine, shared, &mut b, end) {
                    Some(()) => difference(&a, &b, f.undefined),
                    None => format!("  stops at {:x}\n", b.pc.wrapping_sub(pc)),
                };
                if memory.buffer() != result {
                    let at = memory.buffer().iter().zip(&result).position(|(x, y)| x != y).unwrap_or(0);
                    text += &format!("  memory differs at {at:#x}\n");
                }
                if !text.is_empty() {
                    let how = ["interpreted", "translated"][n];
                    let bytes: Vec<String> = code.iter().map(|b| format!("{b:02x}")).collect();
                    let name = format!("{:02x?} {:02x?} {:?}", f.prefix, f.code, f.group);
                    let text = format!("{how}: {}\n  {i:x?}\n{text}", bytes.join(" "));
                    wrong.entry(name).or_insert((0, text)).0 += 1;
                }
            }
        }
        if good == before {
            absent.push(format!("{:02x?} {:02x?}", f.prefix, f.code));
        }
    }
    assert!(good * 4 > forms.len() * count, "only {good} instructions exist");
    let list: Vec<String> =
        wrong.iter().take(40).map(|(n, (k, text))| format!("{n}: {k} times, {text}")).collect();
    assert!(list.is_empty(), "{} kinds differ from the processor:\n{}", wrong.len(), list.join("\n"));
    absent
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn integers_are_those_of_the_processor() {
    singles(&integers(), 0x1234_5678_9abc_def1, 400);
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn vectors_are_those_of_the_processor() {
    singles(&vectors(), 0x8765_4321_0fed_cba9, 400);
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn older_vectors_are_those_of_the_processor() {
    assert_eq!(singles(&older(), 0x0f1e_2d3c_4b5a_6978, 400), [""; 0]);
}

/// Runs a piece of code in every engine, and on the processor when that is possible.
fn everywhere(memory: &mut Memory, code: &[u8], first: &Cpu, check: impl Fn(&str, &Cpu, &[u8])) {
    let Some(mut engines) = engines() else { return };
    let code = [code, &END].concat();
    let pc = memory.put(&code, &[&engines[0].0, &engines[1].0]);
    let end = pc + code.len() as u64 - 2;
    let content = memory.buffer().to_vec();
    let mut first = first.clone();
    first.pc = pc;
    for (engine, how) in engines.iter_mut().zip(["interpreted", "translated"]) {
        memory.buffer().copy_from_slice(&content);
        let mut c = first.clone();
        assert!(finish(&mut engine.1, &engine.0, &mut c, end).is_some(), "{how}: at {:x}", c.pc - pc);
        check(how, &c, memory.buffer());
    }
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    if super::is_direct() {
        memory.buffer().copy_from_slice(&content);
        let mut c = first.clone();
        assert!(run_directly(&mut super::direct::Engine::new(), &mut c, end).is_some(), "at {:x}", c.pc - pc);
        check("processor", &c, memory.buffer());
    }
    memory.buffer().copy_from_slice(&content);
}

/// The registers of MMX are those of the older unit, which can calculate again behind `emms`.
#[test]
fn emms_gives_the_older_unit_back() {
    let (mut memory, mut r) = (Memory::new(), Random(0x1357_9bdf_0246_8ace));
    // `movq mm1, [rsi]`, `fnclex`, `emms`, `fld1`, `fdivs [rsi + 8]`, `fstp st(0)`, `fnstsw ax`, `movq2dq xmm1, mm1`,
    // `emms`, `and eax, 0x25`.
    let code = [
        0x0f, 0x6f, 0x0e, 0xdb, 0xe2, 0x0f, 0x77, 0xd9, 0xe8, 0xd8, 0x76, 0x08, 0xdd, 0xd8, 0xdf, 0xe0, 0xf3,
        0x0f, 0xd6, 0xc9, 0x0f, 0x77, 0x25, 0x25, 0, 0, 0,
    ];
    // Three has no exact quotient, and zero is an error of its own.
    for (by, status) in [(3f32, 0x20), (4.0, 0), (0.0, 4)] {
        let first = state(&mut r, &memory);
        let v = r.next();
        let at = first.x[RSI] as usize - memory.at as usize - CODE;
        memory.buffer()[at..at + 8].copy_from_slice(&v.to_le_bytes());
        memory.buffer()[at + 8..at + 12].copy_from_slice(&by.to_le_bytes());
        everywhere(&mut memory, &code, &first, |how, c, _| {
            assert_eq!((c.v[1], c.x[RAX]), (v as u128, status), "{how}, by {by}");
        });
    }
}

/// `fxsave` and `fxrstor` keep the registers of MMX.
#[test]
fn older_vectors_are_part_of_the_state() {
    let (mut memory, mut r) = (Memory::new(), Random(0x0fed_cba9_8765_4321));
    // `fxsave [rsi + 1024]`, `pxor mm3, mm3`, `movq mm5, mm6`, `fxrstor [rsi + 1024]`, `emms`.
    let code = [
        0x0f, 0xae, 0x86, 0, 4, 0, 0, 0x0f, 0xef, 0xdb, 0x0f, 0x6f, 0xee, 0x0f, 0xae, 0x8e, 0, 4, 0, 0, 0x0f,
        0x77,
    ];
    for _ in 0..20 {
        let first = state(&mut r, &memory);
        let at = first.x[RSI] as usize - memory.at as usize - CODE + 1024 + 32;
        everywhere(&mut memory, &code, &first, |how, c, all| {
            assert_eq!(c.v[OLDER], first.v[OLDER], "{how}");
            for (k, v) in first.v[OLDER].iter().enumerate() {
                assert_eq!(all[at + 16 * k..][..8], v.to_le_bytes()[..8], "{how}, mm{k}");
            }
        });
    }
}

/// A function can return its answer in the flags, and read those of its caller.
#[test]
fn flags_go_through_calls() {
    let Some(mut engines) = engines() else { return };
    let (mut memory, mut r) = (Memory::new(), Random(0x0246_8ace_1357_9bdf));
    // `call` over the end, `ret` with and without a number, and calls through `r10`.
    let compare: &[u8] = &[0x48, 0x39, 0xd8];
    let call: &[u8] = &[0xe8, 0x0a, 0, 0, 0];
    let through: &[u8] = &[0x4c, 0x8d, 0x15, 0x0d, 0, 0, 0, 0x41, 0xff, 0xd2];
    for cc in 0..16u8 {
        // The flag as a byte in `dl`, and the same with a jump over a `mov dl, 7`.
        let set: &[u8] = &[0x0f, 0x90 | cc, 0xc2, 0x70 | cc, 0x02, 0xb2, 0x07, 0x90];
        let end: &[u8] = &END;
        let programs = [
            [call, set, end, compare, &[0xc3]].concat(),
            [call, set, end, compare, &[0xc2, 0, 0]].concat(),
            [through, set, end, compare, &[0xc3]].concat(),
            [compare, call, &[0x90; 8], end, set, &[0xc3]].concat(),
        ];
        for (n, code) in programs.iter().enumerate() {
            let pc = memory.put(code, &[&engines[0].0, &engines[1].0]);
            // The end is the first `ud2`.
            let end = pc + code.windows(2).position(|w| w == END).unwrap() as u64;
            for _ in 0..20 {
                let mut c = state(&mut r, &memory);
                if r.below(3) == 0 {
                    c.x[RBX] = c.x[RAX];
                }
                c.pc = pc;
                let (a, b) = (c.x[RAX], c.x[RBX]);
                let is_set = condition(cc, a, b);
                for (engine, how) in engines.iter_mut().zip(["interpreted", "translated"]) {
                    let mut c = c.clone();
                    assert!(
                        finish(&mut engine.1, &engine.0, &mut c, end).is_some(),
                        "{how} {n}: at {:x}",
                        c.pc - pc
                    );
                    let expected = if is_set { 1 } else { 7 };
                    assert_eq!(
                        c.x[RDX] as u8, expected,
                        "{how}, program {n}, condition {cc}: {a:x} and {b:x}"
                    );
                }
            }
        }
    }
}

/// What a condition says after a comparison.
fn condition(cc: u8, a: u64, b: u64) -> bool {
    let less = (a as i64) < b as i64;
    let v = match cc >> 1 {
        0 => ((a as i64) as i128 - (b as i64) as i128) != a.wrapping_sub(b) as i64 as i128,
        1 => a < b,
        2 => a == b,
        3 => a <= b,
        4 => (a.wrapping_sub(b) as i64) < 0,
        5 => (a.wrapping_sub(b) as u8).count_ones() % 2 == 0,
        6 => less,
        _ => less || a == b,
    };
    v != (cc & 1 != 0)
}

/// A loop with jumps over some of its parts.
pub fn program(r: &mut Random, forms: &[Form]) -> Vec<u8> {
    let count = 4 + r.below(24) as usize;
    let mut parts: Vec<Vec<u8>> = vec![];
    for _ in 0..count {
        let f = forms[r.below(forms.len() as u32) as usize];
        parts.push(instruction(r, &f, true));
    }
    // Before some parts, a jump over the next ones. What lies between has jumps too, so it goes from the end to the start.
    for k in (0..count).rev() {
        if r.below(4) == 0 {
            let over = 1 + (r.below(4) as usize).min(count - k - 1);
            let bytes: usize = parts[k..k + over].iter().map(Vec::len).sum();
            if bytes < 120 {
                parts[k].splice(0..0, [0x70 | r.below(16) as u8, bytes as u8]);
            }
        }
    }
    let mut out = parts.concat();
    // `dec r8d`, and back to the start.
    out.extend([0x41, 0xff, 0xc8, 0x0f, 0x85]);
    let back = -(out.len() as i32 + 4);
    out.extend(back.to_le_bytes());
    out.extend(END);
    out
}

#[test]
fn programs_do_the_same_in_both_engines() {
    let mut r =
        Random(std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x1b2c_3d4e_5f60_7182));
    let count = std::env::var("PROGRAMS").ok().and_then(|s| s.parse().ok()).unwrap_or(4000);
    let Some(mut engines) = engines() else { return };
    let mut memory = Memory::new();
    let mut forms = integers();
    // Where the engines may differ in a flag, no later instruction can show it.
    forms.retain(|f| f.undefined == 0);
    forms.extend(vectors().into_iter().filter(|f| f.prefix == [0x66] && f.code[1] >= 0x60));
    forms.extend(older());
    // It writes where a register of the program says.
    forms.retain(|f| f.code != [0x0f, 0xf7]);
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    let mut direct = super::is_direct().then(super::direct::Engine::new);
    let mut done = 0;
    for n in 0..count {
        let code = program(&mut r, &forms);
        let pc = memory.put(&code, &[&engines[0].0, &engines[1].0]);
        let mut first = state(&mut r, &memory);
        first.pc = pc;
        let content = memory.fill(&mut r);
        let mut results = vec![];
        for (shared, engine) in &mut engines {
            memory.buffer().copy_from_slice(&content);
            let mut c = first.clone();
            let ended = finish(engine, shared, &mut c, pc + code.len() as u64 - 2);
            results.push((ended, c, memory.buffer().to_vec()));
        }
        let [(a_end, a, a_memory), (b_end, b, b_memory)] = &results[..] else { unreachable!() };
        // An instruction that does not exist shows flags that no program reads.
        let mut text = difference(a, b, if a_end.is_some() { 0 } else { ALL });
        if a_end != b_end || a.pc != b.pc {
            text += &format!("  ends at {:x} and {:x}\n", a.pc - pc, b.pc - pc);
        }
        if a_memory != b_memory {
            text += "  memory differs\n";
        }
        // Both engines have the same expanded code, so only the processor shows a mistake in it.
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        if let Some(direct) = &mut direct
            && a_end.is_some()
        {
            memory.buffer().copy_from_slice(&content);
            let mut c = first.clone();
            if run_directly(direct, &mut c, pc + code.len() as u64 - 2).is_some() {
                let mut other = difference(&c, a, 0);
                if memory.buffer() != *a_memory {
                    other += "  memory differs\n";
                }
                if !other.is_empty() {
                    text += &format!("the processor but interpreted:\n{other}");
                }
            }
        }
        done += a_end.is_some() as usize;
        if !text.is_empty() {
            let (mut at, mut list) = (0, String::new());
            while let Some(i) = decode(&code[at..], at as u64).filter(|_| at < code.len()) {
                list += &format!("  {at:3x}: {:02x?}\n", &code[at..at + i.len as usize]);
                at += i.len as usize;
            }
            let state = |c: &Cpu| format!("{:x?} flags {:x}", &c.x[..16], c.host_flags);
            let (from, to) = (state(&first), state(b));
            panic!("program {n} differs, interpreted but translated:\n{text}{list}from {from}\nto {to}");
        }
    }
    assert!(done * 3 > count, "only {done} of {count} programs come to their end");
}
