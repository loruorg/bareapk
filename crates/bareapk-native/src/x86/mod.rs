//! Guest processors for x86-64 programs.
//!
//! On Linux with such a processor, the code runs where it lies, see `direct`. Everywhere else, each instruction becomes some
//! instructions of arm64 that do the same, see [`expand`], and those run like the code of arm64 guests, see
//! [`front`](crate::front).

pub mod decode;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
pub mod direct;
pub mod expand;
pub(crate) mod flags;
mod integer;
mod memory;
mod mmx;
mod older;
pub(crate) mod rare;
mod state;
mod steps;
#[cfg(test)]
pub(crate) mod tests;
mod texts;
mod vector;

use bareapk_os::Os;

use crate::front::{self, Edges, Items};
use decode::{Inst, Map};
use expand::reg;

pub use state::{enter, leave, read_extended, write_extended};

/// True when guests run on the processor of the host itself.
pub fn is_direct() -> bool {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    return direct::is_able();
    #[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
    false
}

impl Inst {
    /// True when the next instruction can come after this one without a jump.
    fn goes_on(&self) -> bool {
        match (self.map, self.code) {
            // Returns, jumps, traps and calls.
            (Map::One, 0xc2 | 0xc3 | 0xcc | 0xe8 | 0xe9 | 0xeb | 0xf4) => false,
            (Map::One, 0xff) => !matches!(self.group(), 2..=5),
            (Map::Two, 0x05 | 0x0b) => false,
            _ => true,
        }
    }
}

impl front::Line for Inst {
    const TEMPORARY: (u32, u32) = {
        let mut general = 0;
        let mut i = 0;
        while i < reg::T.len() {
            general |= 1 << reg::T[i];
            i += 1;
        }
        (general, (1 << reg::MM) - (1 << reg::V))
    };
    const FLAGS: u8 = flags::ALL;
    const LONGEST: u64 = decode::LONGEST as u64;

    fn place(_: u64, at: u64) -> u64 {
        at
    }

    unsafe fn read(_: u64, at: u64) -> Inst {
        // SAFETY: as the caller promises.
        unsafe { decode::read(at) }
    }

    fn at(&self) -> u64 {
        self.pc
    }

    fn next(&self) -> u64 {
        Inst::next(self)
    }

    fn edges(&self) -> Edges {
        let to = Some(self.imm as u64);
        // C has no such functions, but the helpers of Dart return whether two objects are the same in a flag.
        let edges =
            Edges { next: self.goes_on().then(|| Inst::next(self)), unknown: flags::ALL, ..Edges::default() };
        match (self.map, self.code) {
            (Map::One, 0x70..=0x7f | 0xe2 | 0xe3 | 0xe9 | 0xeb) | (Map::Two, 0x80..=0x8f) => {
                Edges { jump: to, ..edges }
            }
            (Map::One, 0xe8) => Edges { jump: to, call: true, ..edges },
            _ => edges,
        }
    }

    fn flags(&self) -> (u8, u8) {
        flags::of(self)
    }

    fn expand(lines: &[Inst], live: &[u8], taken: &[u8], loose: &dyn Fn(u64) -> bool) -> Items {
        expand::expand(lines, live, taken, loose)
    }
}

/// The word that the kernel passes as `AT_HWCAP`: the features in EDX of the first page of `cpuid`.
pub fn features() -> u64 {
    #[cfg(target_arch = "x86_64")]
    if is_direct() {
        return std::arch::x86_64::__cpuid(1).edx as u64;
    }
    rare::FEATURES as u64
}

/// Makes a state that a program has changed one that `XRSTOR` takes: only the parts that guests have, no unknown bits in the
/// control word, and zeros in the rest of the head.
pub fn clean_state(state: &mut [u8]) {
    const PARTS: u64 = 0xe7;
    let (old, new) = state.split_at_mut(512.min(state.len()));
    if new.len() < 64 {
        return;
    }
    let control = u32::from_le_bytes([old[24], old[25], old[26], old[27]]) & 0xffff;
    old[24..28].copy_from_slice(&control.to_le_bytes());
    let parts = u64::from_le_bytes(new[..8].try_into().unwrap_or([0; 8]));
    new[..8].copy_from_slice(&(parts & PARTS).to_le_bytes());
    new[8..64].fill(0);
}

/// The text of `/proc/cpuinfo`, as far as programs read it.
pub fn cpuinfo(os: &Os) -> String {
    let name = os.hardware().map(|phone| phone.processor().unwrap_or_else(|| "Virtual processor".to_owned()));
    let name = name.as_deref().unwrap_or("BareAPK virtual processor");
    let mut s = String::new();
    for i in 0..os.cpu_count() {
        s += &format!(
            "processor\t: {i}\nvendor_id\t: {}\ncpu family\t: 6\nmodel\t\t: 142\nmodel name\t: {name}\n\
             stepping\t: 1\ncpu MHz\t\t: 2400.000\nflags\t\t: {}\nbogomips\t: 4800.00\n\n",
            "GenuineIntel",
            flags()
        );
    }
    s
}

/// The features that Android demands from every x86-64 processor, and those of the host above them.
fn flags() -> String {
    let least = "fpu tsc cx8 cmov mmx fxsr sse sse2 ht syscall nx lm pni ssse3 cx16 sse4_1 sse4_2 popcnt";
    if !is_direct() {
        return format!("{least} aes pclmulqdq");
    }
    #[cfg(target_arch = "x86_64")]
    let more = [
        ("aes", is_x86_feature_detected!("aes")),
        ("pclmulqdq", is_x86_feature_detected!("pclmulqdq")),
        ("avx", is_x86_feature_detected!("avx")),
        ("f16c", is_x86_feature_detected!("f16c")),
        ("fma", is_x86_feature_detected!("fma")),
        ("bmi1", is_x86_feature_detected!("bmi1")),
        ("bmi2", is_x86_feature_detected!("bmi2")),
        ("avx2", is_x86_feature_detected!("avx2")),
    ];
    #[cfg(not(target_arch = "x86_64"))]
    let more: [(&str, bool); 0] = [];
    let more = more.iter().filter(|(_, on)| *on).map(|(name, _)| *name);
    std::iter::once(least).chain(more).collect::<Vec<_>>().join(" ")
}
