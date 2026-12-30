//! Arguments and results between Java code and guest code.

use bareapk_vm::{Env, Ref};

use super::refs;
pub use crate::abi::Writer;
use crate::abi::{Abi, Reader};
use crate::cpu::Cpu;
use crate::user;

/// Passes the words of a Java call on. `shorty` has the letters of the parameters.
pub fn pass(env: &Env, w: &mut Writer<'_>, shorty: &[u8], words: &[u32]) {
    let mut at = words.iter().copied();
    let mut next = || at.next().unwrap_or(0) as u64;
    for letter in shorty {
        match letter {
            b'L' => w.integer(refs::local(env, Ref::from_offset(next() as u32))),
            b'J' => w.long(next() | next() << 32),
            b'D' => w.double(next() | next() << 32),
            b'F' => w.float(next()),
            _ => w.integer(next()),
        }
    }
}

/// The value that the interpreter keeps for what a guest function has left in a register.
pub fn normalize(letter: u8, v: u64) -> u64 {
    match letter {
        b'V' => 0,
        b'Z' => (v & 0xff != 0) as u64,
        b'B' => v as i8 as i32 as u32 as u64,
        b'C' => v as u16 as u64,
        b'S' => v as i16 as i32 as u32 as u64,
        b'J' | b'D' => v,
        _ => v as u32 as u64,
    }
}

/// Where guest code has put the arguments of a `Call...Method`.
#[derive(Clone, Copy)]
pub enum Source {
    /// In registers and on the stack, from this argument on.
    Direct(usize),
    /// A `va_list`.
    List(u64),
    /// An array of `jvalue`.
    Values(u64),
}

/// The raw words of a call. Most calls have few.
pub struct Words {
    few: [u32; 16],
    len: usize,
    many: Vec<u32>,
}

impl Words {
    pub fn new() -> Words {
        Words { few: [0; 16], len: 0, many: vec![] }
    }

    pub fn push(&mut self, v: u32) {
        if self.many.is_empty() && self.len < self.few.len() {
            self.few[self.len] = v;
            self.len += 1;
            return;
        }
        if self.many.is_empty() {
            self.many.extend(self.few);
        }
        self.many.push(v);
    }

    pub fn as_slice(&self) -> &[u32] {
        if self.many.is_empty() { &self.few[..self.len] } else { &self.many }
    }
}

/// Collects the raw words of a call, behind those that are there already.
///
/// `get` turns a reference of the guest into an object.
pub fn collect(
    abi: Abi,
    cpu: &Cpu,
    source: Source,
    shorty: &[u8],
    words: &mut Words,
    mut get: impl FnMut(u64) -> Option<Ref>,
) -> Result<(), Bad> {
    let mut put = |letter: u8, v: u64, double: bool| {
        let raw = match letter {
            b'L' => get(v).ok_or(Bad::Reference(v))?.offset() as u64,
            // Without a prototype, a `float` travels as a `double`.
            b'F' if double => (f64::from_bits(v) as f32).to_bits() as u64,
            _ => normalize(letter, v),
        };
        words.push(raw as u32);
        if matches!(letter, b'J' | b'D') {
            words.push((raw >> 32) as u32);
        }
        Ok(())
    };
    let mut from = match source {
        Source::Values(at) => {
            let bytes = user::read_bytes(at, 8 * shorty.len()).map_err(|_| Bad::Memory(at))?;
            for (letter, b) in shorty.iter().zip(bytes.as_chunks::<8>().0) {
                let mut v = u64::from_le_bytes(*b);
                // An address fills only half of its place when it has 32 bits.
                if *letter == b'L' && !abi.is_wide() {
                    v &= 0xffff_ffff;
                }
                put(*letter, v, false)?;
            }
            return Ok(());
        }
        Source::Direct(first) => Reader::direct(abi, cpu, first),
        Source::List(at) => Reader::list(abi, at).map_err(|_| Bad::Memory(at))?,
    };
    for letter in shorty {
        let v = match letter {
            // A `float` travels as a `double` here.
            b'F' | b'D' => from.double(),
            b'J' => from.long(),
            _ => from.integer(),
        };
        put(*letter, v.map_err(Bad::Memory)?, true)?;
    }
    Ok(())
}

/// Why the arguments of a call make no sense.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    Reference(u64),
    Memory(u64),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variable_list_is_read_in_order() {
        // Two general registers are left, one vector register, and the rest is on the stack.
        let general = [0, 0, 11u64, -12i64 as u64];
        let vector = [0u64, 0, 1.5f64.to_bits(), 0];
        let stack = [13u64, 2.5f64.to_bits(), 14];
        let end = |a: &[u64]| a.as_ptr_range().end as u64;
        let list = [
            stack.as_ptr() as u64,
            end(&general),
            end(&vector),
            (-16i32 as u32 as u64) | (-16i64 as u64) << 32,
        ];
        let mut words = Words::new();
        words.push(7);
        let source = Source::List(list.as_ptr() as u64);
        collect(Abi::Arm64, &Cpu::default(), source, b"IBFSDJ", &mut words, |_| None).unwrap();
        let d = 2.5f64.to_bits();
        assert_eq!(
            words.as_slice(),
            [7, 11, -12i32 as u32, 1.5f32.to_bits(), 13, d as u32, (d >> 32) as u32, 14, 0]
        );
        let bad = collect(Abi::Arm64, &Cpu::default(), Source::Values(16), b"I", &mut words, |_| None);
        assert_eq!(bad, Err(Bad::Memory(16)));
    }
}
