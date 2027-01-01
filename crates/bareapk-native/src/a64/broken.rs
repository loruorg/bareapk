//! An instruction that is broken off between its steps does everything once.
//!
//! Two things can break it off. The page of an access comes only after a fault: then the instruction begins again, so nothing
//! that it reads may have changed before. Or a processor does not see new code at once: then it goes on where it was. Both
//! leave the state of a run without a break.

#[path = "../../tests/common/mod.rs"]
mod common;

#[cfg(target_arch = "aarch64")]
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_NONE, PROT_READ, PROT_WRITE};
use bareapk_os::fault::Fault;
use bareapk_os::{Os, OsConfig, window};
use common::{Group, Random};

#[cfg(target_arch = "aarch64")]
use super::code::Target;
use super::code::{Code, Options, Targets, reason};
use super::decode::decode;
use super::engine::{Engine, How, Shared, guarded};
use super::interp::memory::MISALIGNED_ATOMIC;
use crate::a32::op::{Line as Arm32, Op};
use crate::abi::Abi;
use crate::cpu::{Cpu, Stop};
use crate::front::Line;
use crate::x86::expand::reg::PARITY;
use crate::x86::tests as x86;

/// As large as the pages of all hosts.
const PAGE: usize = 1 << 14;
const CODE: usize = 64 * PAGE;
/// Two pages for operands and two for the stack. Accesses lie around the borders between them.
const PAGES: usize = 4;
/// Room for an instruction and the end behind it.
const SLOT: usize = 64;

const RAX: usize = 0;
const RCX: usize = 1;
const RDX: usize = 2;
const RBX: usize = 3;
const RSP: usize = 4;
const RBP: usize = 5;
const RSI: usize = 6;
const RDI: usize = 7;
const INDEX: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Guest {
    X86,
    Arm64,
    Arm32,
    Thumb,
}

impl Guest {
    fn abi(self) -> Abi {
        match self {
            Guest::X86 => Abi::X86_64,
            Guest::Arm64 => Abi::Arm64,
            Guest::Arm32 | Guest::Thumb => Abi::Arm32,
        }
    }

    /// An instruction at which every program stops.
    fn end(self) -> &'static [u8] {
        match self {
            Guest::X86 => &x86::END,
            Guest::Arm64 => &[0xe0, 0, 0x20, 0xd4],
            Guest::Arm32 => &[0, 0, 0, 0xef],
            Guest::Thumb => &[0, 0xdf],
        }
    }

    /// How many registers there are, and how many vectors. The others have values for one instruction.
    fn registers(self) -> (usize, usize) {
        match self {
            Guest::X86 => (16, 16),
            Guest::Arm64 => (31, 32),
            Guest::Arm32 | Guest::Thumb => (15, 16),
        }
    }
}

/// Instructions of x86-64 with the stack, jumps, texts, and those that other threads see as one step.
const MORE: &[&[u8]] = &[
    // `push` and `pop`.
    &[0x50],
    &[0x54],
    &[0x41, 0x57],
    &[0x6a, 0x85],
    &[0x68, 1, 2, 3, 0x84],
    &[0xff, 0x76, 8],
    &[0xff, 0x74, 0x24, 8],
    &[0x58],
    &[0x5c],
    &[0x5d],
    &[0x41, 0x5f],
    &[0x8f, 0x46, 8],
    &[0x8f, 0x44, 0x24, 8],
    &[0xc9],
    &[0x9c],
    &[0x9d],
    // Returns, calls and jumps.
    &[0xc3],
    &[0xf3, 0xc3],
    &[0xc2, 16, 0],
    &[0xe8, 16, 0, 0, 0],
    &[0xff, 0xd3],
    &[0xff, 0xd4],
    &[0xff, 0x56, 8],
    &[0xff, 0x54, 0x24, 8],
    &[0xff, 0xe3],
    &[0xff, 0x66, 8],
    &[0xeb, 16],
    &[0xe9, 16, 0, 0, 0],
    &[0x72, 16],
    &[0x75, 16],
    &[0x7a, 16],
    &[0x7e, 16],
    &[0x0f, 0x87, 16, 0, 0, 0],
    &[0xe2, 16],
    &[0xe3, 16],
    // Registers.
    &[0x93],
    &[0x48, 0x94],
    &[0x98],
    &[0x48, 0x98],
    &[0x99],
    &[0x48, 0x99],
    &[0x9e],
    &[0x9f],
    &[0xf5],
    &[0xf8],
    &[0xf9],
    &[0xfd],
    &[0x0f, 0xc8],
    // Texts.
    &[0xa4],
    &[0x48, 0xa5],
    &[0xf3, 0xa4],
    &[0xf3, 0x48, 0xa5],
    &[0xaa],
    &[0xf3, 0xab],
    &[0xac],
    &[0x48, 0xad],
    &[0xa6],
    &[0xf3, 0xa6],
    &[0xae],
    &[0xf2, 0xae],
    // One step for other threads.
    &[0xf0, 0x01, 0x46, 8],
    &[0xf0, 0x48, 0x29, 0x5e, 8],
    &[0xf0, 0x21, 0x5e, 8],
    &[0xf0, 0x48, 0x09, 0x5e, 8],
    &[0xf0, 0x30, 0x5e, 8],
    &[0xf0, 0x83, 0x46, 8, 5],
    &[0xf0, 0x11, 0x5e, 8],
    &[0xf0, 0xff, 0x46, 8],
    &[0xf0, 0x48, 0xff, 0x4e, 8],
    &[0xf0, 0xf7, 0x56, 8],
    &[0xf0, 0xf7, 0x5e, 8],
    &[0xf0, 0x0f, 0xc1, 0x5e, 8],
    &[0xf0, 0x48, 0x0f, 0xc1, 0x5e, 8],
    &[0xf0, 0x0f, 0xb1, 0x5e, 8],
    &[0xf0, 0x48, 0x0f, 0xb1, 0x5e, 8],
    &[0xf0, 0x0f, 0xc7, 0x4e, 8],
    &[0xf0, 0x48, 0x0f, 0xc7, 0x4e, 8],
    &[0x86, 0x5e, 8],
    &[0x48, 0x87, 0x5e, 8],
    // The older unit, and its state.
    &[0xd9, 0x46, 8],
    &[0xdd, 0x46, 8],
    &[0xdb, 0x6e, 8],
    &[0xd9, 0x5e, 8],
    &[0xdd, 0x5e, 8],
    &[0xdb, 0x7e, 8],
    &[0x0f, 0xae, 0x46, 0],
    &[0x0f, 0xae, 0x4e, 0],
    &[0x0f, 0xae, 0x56, 0],
    &[0x0f, 0xae, 0x5e, 0],
];

/// Instructions of arm64 that jump, or that need a register which the host does not have.
const JUMPS: &[u32] = &[
    0xd61f_0020,
    0xd61f_0200,
    0xd61f_0380,
    0xd63f_0020,
    0xd63f_0220,
    0xd63f_03c0,
    0xd65f_03c0,
    0xd65f_0220,
    0x1400_0002,
    0x9400_0002,
    0xb400_0043,
    0x3500_0050,
    0x3618_0051,
    0x5400_0041,
    0x1000_007c,
    0x9000_0011,
    0x5800_0051,
    0xd53b_4210,
    0xd51b_4211,
    0xd500_401f,
    0xd53b_d05c,
    0xd51b_d051,
    0xa8c1_4650,
    0x8b1c_0230,
];

/// Guests with 32 bits share their part of the address space, and a random store can go to each place of it.
static SMALL: Mutex<()> = Mutex::new(());

/// Memory for the code and the data of a guest.
struct Memory {
    _alone: Option<MutexGuard<'static, ()>>,
    os: Arc<Os>,
    at: usize,
    used: usize,
}

impl Memory {
    fn new(guest: Guest) -> Memory {
        let mut config = OsConfig::default();
        let is_small = guest.abi() == Abi::Arm32;
        let alone = is_small.then(|| SMALL.lock().unwrap_or_else(PoisonError::into_inner));
        if is_small {
            config.uname.machine = "armv8l".into();
        }
        let os = Os::new(config).unwrap();
        let (all, how) = (PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS);
        // SAFETY: a new mapping changes nothing that exists.
        let at = unsafe { os.mmap(0, CODE + PAGES * PAGE, all, how, -1, 0) }.unwrap();
        bareapk_os::fault::install();
        Memory { _alone: alone, os, at, used: 0 }
    }

    /// Puts an instruction into a slot of its own, with the end in the rest of it.
    fn put(&mut self, guest: Guest, code: &[u8]) -> u64 {
        assert!(self.used + SLOT <= CODE, "too much code for a test");
        let bytes: Vec<u8> = code.iter().chain(guest.end().iter().cycle()).take(SLOT).copied().collect();
        let to = self.at + self.used;
        // SAFETY: the bytes lie in the part for code of the mapping.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, SLOT) };
        self.used += SLOT;
        match guest {
            Guest::X86 | Guest::Arm64 => to as u64,
            Guest::Arm32 => to as u32 as u64,
            Guest::Thumb => to as u32 as u64 | 1,
        }
    }

    fn data(&mut self) -> &mut [u8] {
        // SAFETY: the mapping lives as long as this value, and nothing else has a reference to its end.
        unsafe { std::slice::from_raw_parts_mut((self.at + CODE) as *mut u8, PAGES * PAGE) }
    }

    /// The border between the two pages for operands, and the one in the stack.
    fn borders(&self) -> [u64; 2] {
        [1, 3].map(|n| (self.at + CODE + n * PAGE) as u64)
    }

    fn protect(&self, page: usize, how: i32) {
        // SAFETY: the page belongs to the mapping, and no reference to it is alive.
        unsafe { self.os.mprotect(self.at + CODE + page * PAGE, PAGE, how) }.unwrap();
    }

    /// Closes some pages, or makes them read-only.
    fn close(&self, r: &mut Random) {
        for page in 0..PAGES {
            self.protect(page, r.pick(&[PROT_NONE, PROT_NONE, PROT_READ, PROT_READ | PROT_WRITE]));
        }
    }

    /// Opens the page of a fault. False when it is none of these.
    fn open(&self, f: &Fault) -> bool {
        let page = f.address.wrapping_sub(self.at + CODE) / PAGE;
        if page < PAGES {
            self.protect(page, PROT_READ | PROT_WRITE);
        }
        page < PAGES
    }

    fn open_all(&self) {
        (0..PAGES).for_each(|page| self.protect(page, PROT_READ | PROT_WRITE));
    }

    /// Whether code can run at an address. Jumps to other places end a piece of code.
    fn has_code(&self) -> impl Fn(u64) -> bool + use<> {
        let range = self.at as u64..(self.at + CODE) as u64;
        move |at| range.contains(&at)
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: nobody runs code there any more.
        let _ = unsafe { self.os.munmap(self.at, CODE + PAGES * PAGE) };
    }
}

/// Numbers, and addresses near one of the borders. `back` is an address with code.
fn contents(r: &mut Random, borders: [u64; 2], back: u64) -> Vec<u8> {
    let word = |r: &mut Random| match r.below(4) {
        0 => r.next(),
        1 => r.pick(&borders) + 8 * r.below(16),
        2 => back,
        _ => r.vector() as u64,
    };
    (0..PAGES * PAGE / 8).flat_map(|_| word(r).to_le_bytes()).collect()
}

/// All instructions for the test of a guest.
fn instructions(r: &mut Random, guest: Guest) -> Vec<Vec<u8>> {
    match guest {
        Guest::X86 => {
            let mut other = x86::Random(r.next() | 1);
            let forms: Vec<x86::Form> = x86::integers().into_iter().chain(x86::vectors()).collect();
            let many = forms.iter().flat_map(|f| std::iter::repeat_n(f, 5));
            let mut all: Vec<Vec<u8>> = many.map(|f| x86::instruction(&mut other, f, false)).collect();
            all.extend(MORE.iter().flat_map(|c| std::iter::repeat_n(c.to_vec(), 12)));
            all
        }
        Guest::Arm64 => {
            let one = |r: &mut Random, group| common::good_instruction(r, group).0;
            let mut all: Vec<u32> = (0..3000).map(|_| one(r, Group::Memory)).collect();
            all.extend((0..800).map(|_| one(r, Group::Integer)));
            all.extend((0..400).map(|_| one(r, Group::Vector)));
            all.extend(JUMPS.iter().flat_map(|w| std::iter::repeat_n(*w, 8)));
            all.iter().map(|w| w.to_le_bytes().to_vec()).collect()
        }
        Guest::Arm32 => (0..5000)
            .map(|_| {
                let raw = r.next() as u32;
                let raw = if r.below(2) == 0 { raw & 0x0fff_ffff | 0xe000_0000 } else { raw };
                raw.to_le_bytes().to_vec()
            })
            .collect(),
        Guest::Thumb => (0..5000)
            .map(|_| {
                let (a, b) = (r.next() as u16, r.next() as u16);
                let a = if r.below(3) == 0 { a } else { a | 0xe800 };
                // From here on, an instruction has two parts.
                if a >= 0xe800 {
                    [a.to_le_bytes(), b.to_le_bytes()].concat()
                } else {
                    a.to_le_bytes().to_vec()
                }
            })
            .collect(),
    }
}

/// True for instructions whose result is another one each time, or that change how the next one is read, and for jumps back, which
/// can be loops without an end.
fn is_unfit(guest: Guest, pc: u64, code: &[u8]) -> bool {
    match guest {
        Guest::X86 | Guest::Arm64 => false,
        Guest::Thumb if code[1] == 0xbf => true,
        Guest::Arm32 | Guest::Thumb => {
            // SAFETY: the instruction lies in the memory of the test.
            let line = unsafe { Arm32::read(window::base(), pc) };
            line.edges().jump.is_some_and(|to| to as u32 <= pc as u32)
                || matches!(line.op, Op::Undefined | Op::ReadCounter { .. } | Op::Service)
        }
    }
}

/// A state in which most accesses go to the borders.
fn state(r: &mut Random, guest: Guest, code: &[u8], memory: &mut Memory) -> Cpu {
    let [data, stack] = memory.borders();
    let near = |r: &mut Random| data - 64 + r.below(128);
    let mut c = r.state();
    match guest {
        Guest::X86 => {
            c = Cpu { v: c.v, ..Cpu::default() };
            let mut other = x86::Random(r.next() | 1);
            c.x[..16].iter_mut().for_each(|x| *x = other.value());
            c.x[RSI] = near(r);
            c.x[RSP] = stack - 32 + 8 * r.below(8);
            c.x[INDEX] = r.below(32);
            if r.below(2) == 0 {
                [RDI, RBP, RBX].iter().for_each(|k| c.x[*k] = near(r));
                c.x[RCX] = r.below(5);
            }
            if r.below(2) == 0 {
                // What a comparison finds in memory.
                let at = (c.x[RSI] + 8 - memory.at as u64) as usize - CODE;
                let word = |at: usize, memory: &mut Memory| {
                    memory.data()[at..at + 8].iter().rev().fold(0, |v, b| v << 8 | *b as u64)
                };
                c.x[RAX] = word(at, memory);
                c.x[RDX] = if r.below(2) == 0 { word(at + 8, memory) } else { c.x[RAX] >> 32 };
            }
            c.host_flags = (r.next() as u32) & 0x8c5 | 0x202;
            crate::x86::enter(&mut c);
        }
        Guest::Arm64 => {
            let raw = u32::from_le_bytes([code[0], code[1], code[2], code[3]]);
            c.fpcr = 0;
            common::aim(r, &mut c, &decode(raw), data - 2048 - 64);
        }
        Guest::Arm32 | Guest::Thumb => {
            c = Cpu { v: c.v, nzcv: c.nzcv, ..Cpu::default() };
            for x in &mut c.x[..15] {
                *x = match r.below(5) {
                    0 => 4 * r.below(16),
                    1 => near(r),
                    2 => r.integer(),
                    _ => near(r) & !7,
                } as u32 as u64;
            }
            c.x[13] = (stack - 32 + 8 * r.below(8)) as u32 as u64;
            c.x[crate::a32::expand::reg::BASE as usize] = window::base();
        }
    }
    c
}

/// Both ways to run a guest: its translation, and the interpreter with one instruction at a time.
struct Engines {
    code: Code,
    targets: Box<Targets>,
    shared: Shared,
    engine: Engine,
}

impl Engines {
    fn new(guest: Guest) -> Engines {
        let shared = Shared::new(0..0, guest.abi(), How::Best);
        shared.interpret_only();
        let code = Code::new(Options { guest: guest.abi(), ..Options::default() });
        Engines { code, targets: Targets::new(), shared, engine: Engine::default() }
    }

    /// Enters a translation. Returns why it has ended.
    fn enter(&mut self, c: &mut Cpu, entry: u64) -> Result<u32, Fault> {
        let (code, targets) = (&self.code, &self.targets);
        match guarded(|| code.enter(c, entry, targets), reason::LOOKUP) {
            Err(_) if code.take_fault() => Ok(reason::INTERPRET),
            other => other,
        }
    }

    /// Runs the instruction at the program counter once, in its translation when there is an entry. `Ok(false)` for one that
    /// does not exist, and for an address at which the guest's processor refuses it: some hosts do not.
    fn run(&mut self, c: &mut Cpu, entry: Option<u64>) -> Result<bool, Fault> {
        let start = c.pc;
        if let Some(entry) = entry
            && (self.enter(c, entry)? != reason::INTERPRET || c.pc != start)
        {
            return Ok(true);
        }
        // An access that keeps an order can need a second try without one.
        for _ in 0..3 {
            let stop = self.engine.run_steps(c, &self.shared, 1)?;
            if matches!(stop, Stop::Undefined | Stop::Break(MISALIGNED_ATOMIC)) {
                return Ok(false);
            }
            if c.pc != start {
                break;
            }
        }
        Ok(true)
    }
}

/// What two states have in a different way.
fn difference(guest: Guest, a: &Cpu, b: &Cpu, with_flags: bool) -> String {
    let (general, vectors) = guest.registers();
    let mut out = String::new();
    let mut compare = |name: String, x: u128, y: u128| {
        if x != y {
            out += &format!("    {name}: {x:x}, broken off {y:x}\n");
        }
    };
    (0..general).for_each(|i| compare(format!("r{i}"), a.x[i] as u128, b.x[i] as u128));
    (0..vectors).for_each(|i| compare(format!("v{i}"), a.v[i], b.v[i]));
    compare("pc".into(), a.pc as u128, b.pc as u128);
    compare("sp".into(), a.sp as u128, b.sp as u128);
    compare("tpidr".into(), a.tpidr as u128, b.tpidr as u128);
    if with_flags {
        compare("flags".into(), a.nzcv as u128, b.nzcv as u128);
        if guest == Guest::X86 {
            let odd = |c: &Cpu| (c.x[PARITY as usize] as u8).count_ones() as u128 % 2;
            compare("parity".into(), odd(a), odd(b));
        }
    }
    out
}

/// Mistakes by their instruction. A test shows all of them at once.
#[derive(Default)]
struct Mistakes(BTreeMap<String, (usize, String)>);

impl Mistakes {
    fn add(&mut self, code: &[u8], text: String) {
        let name = code.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
        self.0.entry(name).or_insert((0, text)).0 += 1;
    }

    fn check(self, what: &str) {
        let list: Vec<String> =
            self.0.iter().take(30).map(|(name, (n, text))| format!("{name}, {n} times:\n{text}")).collect();
        assert!(list.is_empty(), "{what}: {} instructions are wrong\n{}", self.0.len(), list.concat());
    }
}

/// True for the instructions on texts, which are allowed to end in the middle.
fn goes_in_parts(guest: Guest, code: &[u8]) -> bool {
    guest == Guest::X86 && code.iter().any(|b| matches!(b, 0xa4..=0xa7 | 0xaa..=0xaf))
}

/// Runs an instruction whose pages come one after the other. `None` for one that the processor refuses.
fn run_late(
    r: &mut Random,
    engines: &mut Engines,
    memory: &mut Memory,
    (guest, code, entry): (Guest, &[u8], Option<u64>),
    first: &Cpu,
    faults: &mut usize,
) -> Result<Option<Cpu>, String> {
    let mut c = first.clone();
    memory.close(r);
    for _ in 0..2 * PAGES {
        match engines.run(&mut c, entry) {
            Ok(is_done) => return Ok(is_done.then_some(c)),
            Err(f) if !memory.open(&f) => return Err(format!("    {f:x?} belongs to nobody\n")),
            Err(_) => *faults += 1,
        }
        // The handler for signals of an x86 guest sees the state before the instruction.
        if guest == Guest::X86 && !goes_in_parts(guest, code) {
            let text = difference(guest, first, &c, false);
            if !text.is_empty() {
                return Err(format!("  at the fault:\n{text}"));
            }
        }
    }
    Err("    it does not end\n".into())
}

fn pages_that_come_late(guest: Guest) {
    let mut r = Random(0x1357_2468_9bdf_ace1 ^ (guest as u64) << 20);
    let (mut memory, mut engines, mut wrong) = (Memory::new(guest), Engines::new(guest), Mistakes::default());
    let (mut good, mut faults) = (0, 0);
    let back = memory.put(guest, &[]);
    for code in instructions(&mut r, guest) {
        if memory.used + SLOT > CODE {
            break;
        }
        let pc = memory.put(guest, &code);
        if is_unfit(guest, pc, &code) {
            memory.used -= SLOT;
            continue;
        }
        let content = contents(&mut r, memory.borders(), back);
        memory.data().copy_from_slice(&content);
        let first = Cpu { pc, ..state(&mut r, guest, &code, &mut memory) };
        let has_code = memory.has_code();
        let entry =
            if engines.code.is_on() { engines.code.translate(pc, [0; 2], None, has_code) } else { None };
        for entry in [None, entry] {
            memory.data().copy_from_slice(&content);
            let mut a = first.clone();
            if !matches!(engines.run(&mut a, entry), Ok(true)) {
                break;
            }
            let result = memory.data().to_vec();
            good += 1;
            for _ in 0..3 {
                memory.data().copy_from_slice(&content);
                let case = (guest, &code[..], entry);
                let end = run_late(&mut r, &mut engines, &mut memory, case, &first, &mut faults);
                memory.open_all();
                let mut text = match end {
                    Ok(Some(b)) => difference(guest, &a, &b, true),
                    Ok(None) => break,
                    Err(text) => text,
                };
                if text.is_empty() && memory.data() != result {
                    text = "    memory differs\n".into();
                }
                if !text.is_empty() {
                    let how = if entry.is_some() { "translated" } else { "interpreted" };
                    wrong.add(&code, format!("  {how}\n{text}"));
                }
            }
        }
    }
    println!("{guest:?}: {good} runs of instructions, {faults} faults");
    wrong.check("with pages that come late");
    assert!(good > 1000 && faults > 1000, "only {good} runs with {faults} faults");
}

#[test]
fn x86_waits_for_its_pages() {
    pages_that_come_late(Guest::X86);
}

#[test]
fn arm64_waits_for_its_pages() {
    pages_that_come_late(Guest::Arm64);
}

#[test]
fn arm32_waits_for_its_pages() {
    pages_that_come_late(Guest::Arm32);
    pages_that_come_late(Guest::Thumb);
}

/// Nobody has the address zero. Functions of Rust on pointers refuse it, but the guest must get a fault, as at each other address.
#[test]
fn the_address_zero_is_a_fault() {
    /// An instruction, the registers with an address in memory, and one more register with its number.
    type Case<'a> = (&'a [u8], &'a [usize], (usize, u64));
    const NO: (usize, u64) = (RCX, 5);
    const X86: &[Case] = &[
        (&[0xf3, 0xa4], &[RSP], NO),
        (&[0xf3, 0xa4], &[RSP, RSI], NO),
        (&[0xf3, 0xa4], &[RSP, RDI], NO),
        (&[0xf3, 0x48, 0xa5], &[RSP, RSI], NO),
        (&[0xf3, 0xaa], &[RSP], NO),
        (&[0xf3, 0xa6], &[RSP], NO),
        (&[0xf2, 0xae], &[RSP], NO),
        (&[0xa4], &[RSP], NO),
        (&[0xaa], &[RSP], NO),
        (&[0xac], &[RSP], NO),
        // Loads and stores through `rsi`, of all sizes.
        (&[0x8a, 0x06], &[RSP], NO),
        (&[0x88, 0x06], &[RSP], NO),
        (&[0x66, 0x8b, 0x06], &[RSP], NO),
        (&[0x48, 0x8b, 0x06], &[RSP], NO),
        (&[0x48, 0x89, 0x06], &[RSP], NO),
        (&[0x48, 0x11, 0x06], &[RSP], NO),
        (&[0xf3, 0x0f, 0x6f, 0x06], &[RSP], NO),
        (&[0xf3, 0x0f, 0x7f, 0x06], &[RSP], NO),
        (&[0x66, 0x0f, 0xfc, 0x06], &[RSP], NO),
        (&[0x66, 0x0f, 0x3a, 0x63, 0x06, 0], &[RSP], NO),
        (&[0x66, 0x0f, 0xf7, 0xc0], &[RSP], NO),
        // One step for other threads.
        (&[0xf0, 0x01, 0x06], &[RSP], NO),
        (&[0xf0, 0x10, 0x06], &[RSP], NO),
        (&[0xf0, 0x48, 0x0f, 0xb1, 0x0e], &[RSP], NO),
        (&[0xf0, 0x0f, 0xc7, 0x0e], &[RSP], NO),
        (&[0xf0, 0x48, 0x0f, 0xc7, 0x0e], &[RSP], NO),
        // The state of the vector unit, the stack and jumps.
        (&[0x0f, 0xae, 0x06], &[RSP], NO),
        (&[0x0f, 0xae, 0x0e], &[RSP], NO),
        (&[0x8f, 0x06], &[RSP], NO),
        (&[0xff, 0x16], &[RSP], NO),
        (&[0xff, 0x26], &[RSP], NO),
        (&[0xc3], &[], NO),
        (&[0x9d], &[], NO),
        (&[0x50], &[], (RSP, 8)),
        (&[0x9c], &[], (RSP, 8)),
    ];
    // Loads, stores, pairs, exchanges and vectors through `x1`.
    const ARM64: [u32; 16] = [
        0xf940_0020,
        0x3900_0020,
        0x7940_0020,
        0x3dc0_0020,
        0x3d80_0020,
        0xa940_0820,
        0xa900_0820,
        0xb8e2_0020,
        0xc8e2_fc20,
        0xc85f_7c20,
        0x88df_fc20,
        0x889f_fc20,
        0x4c40_7020,
        0x4c00_7020,
        0xf840_8420,
        0xf81f_8c22,
    ];
    let arm64: Vec<[u8; 4]> = ARM64.iter().map(|word| word.to_le_bytes()).collect();
    // The last one moves its address down by 8 first. It stores another register, as Arm leaves open what happens else.
    let arm64 =
        arm64.iter().enumerate().map(|(n, code)| (&code[..], &[][..], (1, if n == 15 { 8 } else { 0 })));
    let all: [(Guest, Vec<Case<'_>>); 2] = [(Guest::X86, X86.to_vec()), (Guest::Arm64, arm64.collect())];
    for (guest, cases) in all {
        let (mut memory, mut engines) = (Memory::new(guest), Engines::new(guest));
        let [data, _] = memory.borders();
        for (code, there, (register, number)) in cases {
            let pc = memory.put(guest, code);
            // The mask of `maskmovdqu` wants all bytes.
            let mut first = Cpu { pc, v: [u128::MAX; 32], ..Cpu::default() };
            there.iter().for_each(|r| first.x[*r] = data);
            first.x[register] = number;
            let on = engines.code.is_on();
            let entry = if on { engines.code.translate(pc, [0; 2], None, memory.has_code()) } else { None };
            for entry in [None, entry] {
                let mut c = first.clone();
                let fault = engines.run(&mut c, entry).expect_err("nobody has this address");
                assert_eq!(fault.address, 0, "{guest:?} {code:02x?}, translated: {}", entry.is_some());
                let text = difference(guest, &first, &c, false);
                assert!(text.is_empty(), "{guest:?} {code:02x?}\n{text}");
            }
        }
        // A jump to nowhere.
        let mut c = Cpu::default();
        assert_eq!(engines.run(&mut c, None).map_err(|fault| fault.address), Err(0), "{guest:?}");
    }
}

/// The same for whole programs, whose instructions share flags with their neighbours.
#[test]
fn programs_wait_for_their_pages() {
    let mut r = Random(0x0f1e_2d3c_4b5a_6979);
    let mut forms = x86::integers();
    // A flag without a defined value depends on where the translation begins.
    forms.retain(|f| f.undefined == 0);
    forms.extend(x86::vectors().into_iter().filter(|f| f.prefix == [0x66] && f.code[1] >= 0x60));
    let mut memory = Memory::new(Guest::X86);
    let has_code = memory.has_code();
    let mut faults = 0;
    for interprets in [true, false] {
        let (shared, mut engine) = (Shared::new(0..0, Abi::X86_64, How::Best), Engine::default());
        shared.translate_all();
        if interprets {
            shared.interpret_only();
        }
        for n in 0..600 {
            let mut other = x86::Random(r.next() | 1);
            let code = x86::program(&mut other, &forms);
            let slots = code.len().div_ceil(SLOT);
            if memory.used + slots * SLOT > CODE {
                memory.used = 0;
                shared.invalidate(memory.at as u64..(memory.at + CODE) as u64);
            }
            let pc = memory.at as u64 + memory.used as u64;
            // SAFETY: the bytes lie in the part for code of the mapping.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), pc as *mut u8, code.len()) };
            memory.used += slots * SLOT;
            let content = contents(&mut r, memory.borders(), pc);
            memory.data().copy_from_slice(&content);
            let mut first = Cpu { pc, ..state(&mut r, Guest::X86, &[], &mut memory) };
            crate::x86::leave(&mut first);
            // The counter of the loop.
            first.x[8] = 1 + r.below(4);
            let (mut a, mut b) = (first.clone(), first);
            let ends = |stop: &Result<Stop, Fault>| matches!(stop, Ok(Stop::Undefined));
            if !ends(&engine.run(&mut a, &shared, 100_000, &has_code)) {
                continue;
            }
            let result = memory.data().to_vec();
            memory.data().copy_from_slice(&content);
            let mut stop = Ok(Stop::Budget);
            for _ in 0..100_000 {
                memory.close(&mut r);
                stop = engine.run(&mut b, &shared, 1, &has_code);
                while let Err(f) = &stop
                    && memory.open(f)
                {
                    faults += 1;
                    stop = engine.run(&mut b, &shared, 1, &has_code);
                }
                if stop != Ok(Stop::Budget) {
                    break;
                }
            }
            memory.open_all();
            assert!(ends(&stop), "program {n}: {stop:x?} at {:x}", b.pc.wrapping_sub(pc));
            let mut text = difference(Guest::X86, &a, &b, false);
            // An instruction that does not exist shows flags that no program reads.
            if a.host_flags != b.host_flags && a.pc == pc + (code.len() - x86::END.len()) as u64 {
                text += &format!("    flags: {:x}, broken off {:x}\n", a.host_flags, b.host_flags);
            }
            if memory.data() != result {
                text += "    memory differs\n";
            }
            assert!(text.is_empty(), "program {n}, interpreted: {interprets}\n{text}{code:02x?}");
        }
    }
    println!("{faults} faults in programs");
    assert!(faults > 1000, "only {faults} faults");
}

#[cfg(target_arch = "aarch64")]
thread_local! {
    /// The address of an instruction that the processor does not see yet, and the instruction.
    static MISSING: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
}

/// The handler has made new code visible: now the instruction is there.
#[cfg(target_arch = "aarch64")]
pub fn arrive(pc: usize) {
    let (at, word) = MISSING.get();
    if at == pc {
        MISSING.set((0, 0));
        super::code::host::write(at as *mut u8, &word.to_le_bytes());
    }
}

/// A return looks into the table of the thread. Addresses of x86-64 and T32 code are no multiples of 4, and all of them have
/// their place inside of it.
#[test]
#[cfg(target_arch = "aarch64")]
fn returns_find_their_place_in_the_table() {
    for guest in [Guest::X86, Guest::Arm64, Guest::Arm32, Guest::Thumb] {
        let (mut memory, mut engines) = (Memory::new(guest), Engines::new(guest));
        if !engines.code.is_on() {
            eprintln!("SKIPPED: this processor cannot run translated code");
            return;
        }
        // `ret`, `ret`, `bx lr` in both sets.
        let code: &[u8] = match guest {
            Guest::X86 => &[0xc3],
            Guest::Arm64 => &[0xc0, 0x03, 0x5f, 0xd6],
            Guest::Arm32 => &[0x1e, 0xff, 0x2f, 0xe1],
            Guest::Thumb => &[0x70, 0x47],
        };
        let pc = memory.put(guest, code);
        let entry = engines.code.translate(pc, [0; 2], None, memory.has_code()).unwrap();
        // The table counts the bytes of 16 KB, so the last addresses before such a border have its last entries.
        let border = (pc | 0x3fff) + 1;
        let (step, set) = match guest {
            Guest::X86 => (1, 0),
            Guest::Thumb => (2, 1),
            Guest::Arm64 | Guest::Arm32 => (4, 0),
        };
        for back in (border - 32..border + 32).step_by(step).map(|at| at | set) {
            let bytes: Vec<u8> = guest.end().iter().cycle().take(SLOT).copied().collect();
            let place = memory.at + ((back & !set) as u32).wrapping_sub(memory.at as u32) as usize;
            // SAFETY: the bytes lie in the part for code of the mapping.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), place as *mut u8, SLOT) };
            engines.code.invalidate(place as u64..(place + SLOT) as u64);
            let target = engines.code.translate(back, [0; 2], None, memory.has_code()).unwrap();
            *engines.targets.at(guest.abi(), back) = Target { pc: back, entry: target };
            let mut c = Cpu { pc, ..Cpu::default() };
            let stack = memory.borders()[1];
            memory.data()[3 * PAGE..3 * PAGE + 8].copy_from_slice(&back.to_le_bytes());
            c.x[if guest == Guest::Arm64 { 30 } else { 14 }] = back;
            if guest == Guest::X86 {
                c.x[RSP] = stack;
            }
            c.x[crate::a32::expand::reg::BASE as usize] = window::base();
            // Without the entry, the runtime would have to find the place.
            assert_eq!(engines.enter(&mut c, entry), Ok(reason::INTERPRET), "{guest:?} to {back:x}");
            assert_eq!(c.pc, back, "{guest:?}");
        }
    }
}

/// The memory behind the table belongs to others. A return never reads it, whatever its address is, and so it cannot fault behind
/// its access to the stack.
#[test]
#[cfg(target_arch = "aarch64")]
fn returns_do_not_read_behind_the_table() {
    const SIZE: usize = size_of::<Targets>();
    let (mut memory, engines) = (Memory::new(Guest::X86), Engines::new(Guest::X86));
    if !engines.code.is_on() {
        eprintln!("SKIPPED: this processor cannot run translated code");
        return;
    }
    let pc = memory.put(Guest::X86, &[0xc3]);
    let entry = engines.code.translate(pc, [0; 2], None, memory.has_code()).unwrap();
    let (all, how) = (PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS);
    // SAFETY: a new mapping changes nothing that exists.
    let room = unsafe { memory.os.mmap(0, 3 * SIZE, all, how, -1, 0) }.unwrap();
    let table = room.next_multiple_of(SIZE);
    // SAFETY: the pages belong to the mapping, which nobody else uses.
    unsafe { memory.os.mprotect(table + SIZE, SIZE, PROT_NONE) }.unwrap();
    // SAFETY: the place has the size and the alignment of the table, and zeros are one without entries.
    let targets = unsafe { &*(table as *const Targets) };
    let stack = memory.borders()[1];
    for back in 0x5b_3f00..0x5b_4010u64 {
        memory.data()[3 * PAGE..3 * PAGE + 8].copy_from_slice(&back.to_le_bytes());
        let mut c = Cpu { pc, ..Cpu::default() };
        c.x[RSP] = stack;
        let why = guarded(|| engines.code.enter(&mut c, entry, targets), reason::INTERPRET);
        assert_eq!((why, c.pc, c.x[RSP]), (Ok(reason::LOOKUP), back, stack + 8), "to {back:x}");
    }
    // SAFETY: nobody uses the table any more.
    unsafe { memory.os.munmap(room, 3 * SIZE) }.unwrap();
}

/// Breaks the translation of each instruction off at each of its words.
#[cfg(target_arch = "aarch64")]
fn code_that_comes_late(guest: Guest) {
    let mut r = Random(0x2468_1357_ace1_9bdf ^ (guest as u64) << 20);
    let (mut memory, mut engines, mut wrong) = (Memory::new(guest), Engines::new(guest), Mistakes::default());
    if !engines.code.is_on() {
        eprintln!("SKIPPED: this processor cannot run translated code");
        return;
    }
    // The way back from a function, with and without a place in the table of the thread.
    let back = memory.put(guest, &[]);
    let entry = engines.code.translate(back, [0; 2], None, memory.has_code()).unwrap();
    *engines.targets.at(guest.abi(), back) = Target { pc: back, entry };
    let mut breaks = 0;
    for code in instructions(&mut r, guest) {
        if memory.used + SLOT > CODE {
            break;
        }
        let pc = memory.put(guest, &code);
        if is_unfit(guest, pc, &code) {
            memory.used -= SLOT;
            continue;
        }
        let content = contents(&mut r, memory.borders(), back);
        memory.data().copy_from_slice(&content);
        let first = Cpu { pc, ..state(&mut r, guest, &code, &mut memory) };
        let Some(entry) = engines.code.translate(pc, [0; 2], None, memory.has_code()) else { continue };
        let words = engines.code.words_of(pc).unwrap();
        let mut a = first.clone();
        let Ok(why) = engines.enter(&mut a, entry) else { continue };
        if why == reason::INTERPRET && a.pc == pc {
            // Nothing of it runs in the translation.
            continue;
        }
        let result = memory.data().to_vec();
        for at in words.step_by(4) {
            memory.data().copy_from_slice(&content);
            // SAFETY: the word belongs to the code of the region.
            let word = unsafe { (at as usize as *const u32).read() };
            MISSING.set((at as usize, word));
            super::code::host::write(at as usize as *mut u8, &[0; 4]);
            let mut b = first.clone();
            let end = engines.enter(&mut b, entry);
            if MISSING.get().0 != 0 {
                // The way of this instruction does not go through the word.
                arrive(at as usize);
            } else {
                breaks += 1;
            }
            let mut text = difference(guest, &a, &b, true);
            if a.x != b.x || a.v != b.v || a.fpsr != b.fpsr {
                text += "    values for one instruction differ\n";
            }
            if memory.data() != result {
                text += "    memory differs\n";
            }
            if end != Ok(why) {
                text += &format!("    ends with {end:x?}\n");
            }
            if !text.is_empty() {
                wrong.add(&code, format!("  broken off at {:#x}, {word:08x}\n{text}", at - entry));
            }
        }
    }
    println!("{guest:?}: {breaks} breaks");
    wrong.check("with code that comes late");
    assert!(breaks > 5000, "only {breaks} breaks");
}

#[test]
#[cfg(target_arch = "aarch64")]
fn new_code_of_x86_can_come_late() {
    code_that_comes_late(Guest::X86);
}

#[test]
#[cfg(target_arch = "aarch64")]
fn new_code_of_arm64_can_come_late() {
    code_that_comes_late(Guest::Arm64);
}

#[test]
#[cfg(target_arch = "aarch64")]
fn new_code_of_arm32_can_come_late() {
    code_that_comes_late(Guest::Arm32);
    code_that_comes_late(Guest::Thumb);
}
