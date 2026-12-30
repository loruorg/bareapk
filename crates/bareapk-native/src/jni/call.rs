//! Arguments and results between Java code and guest code: the rules of arm64 for calls.

use bareapk_os::Errno;
use bareapk_vm::{Env, Ref};

use super::refs;
use crate::a64::cpu::Cpu;
use crate::user;

/// Registers for integers, and as many for floating point numbers.
const REGISTERS: usize = 8;

/// Puts arguments where a guest function looks for them.
pub struct Writer<'a> {
    cpu: &'a mut Cpu,
    general: usize,
    vector: usize,
    /// Arguments for which no register is left.
    stack: Vec<u64>,
}

impl<'a> Writer<'a> {
    pub fn new(cpu: &'a mut Cpu) -> Writer<'a> {
        Writer { cpu, general: 0, vector: 0, stack: vec![] }
    }

    pub fn integer(&mut self, v: u64) {
        if self.general < REGISTERS {
            self.cpu.x[self.general] = v;
            self.general += 1;
        } else {
            self.stack.push(v);
        }
    }

    pub fn float(&mut self, bits: u64) {
        if self.vector < REGISTERS {
            self.cpu.v[self.vector] = bits as u128;
            self.vector += 1;
        } else {
            self.stack.push(bits);
        }
    }

    /// Puts the rest on the stack, below the stack pointer of now.
    pub fn finish(self) -> Result<(), Errno> {
        if self.stack.is_empty() {
            return Ok(());
        }
        let sp = (self.cpu.sp - 8 * self.stack.len() as u64) & !15;
        let bytes: Vec<u8> = self.stack.iter().flat_map(|w| w.to_le_bytes()).collect();
        user::write_bytes(sp, &bytes)?;
        self.cpu.sp = sp;
        Ok(())
    }
}

/// Passes the words of a Java call on. `shorty` has the letters of the parameters.
pub fn pass(env: &Env, w: &mut Writer<'_>, shorty: &[u8], words: &[u32]) {
    let mut at = words.iter().copied();
    let mut next = || at.next().unwrap_or(0) as u64;
    for letter in shorty {
        match letter {
            b'L' => w.integer(refs::local(env, Ref::from_offset(next() as u32))),
            b'J' => w.integer(next() | next() << 32),
            b'D' => w.float(next() | next() << 32),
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

/// A copy of the arguments in registers, with the place of the next one, so that reading them needs no more checks.
struct Areas {
    general: [u64; REGISTERS],
    vector: [u64; REGISTERS],
    next_general: usize,
    next_vector: usize,
    stack: u64,
}

impl Areas {
    fn direct(cpu: &Cpu, first: usize) -> Areas {
        let mut general = [0; REGISTERS];
        general.copy_from_slice(&cpu.x[..REGISTERS]);
        let vector = std::array::from_fn(|i| cpu.v[i] as u64);
        Areas { general, vector, next_general: first, next_vector: 0, stack: cpu.sp }
    }

    /// The list has the stack, the ends of two areas with registers, and the distance of the next argument to each end.
    fn list(at: u64) -> Result<Areas, Errno> {
        let w: [u64; 4] = user::read(at)?;
        let left = |distance: i32, size: u32| (distance.min(0).unsigned_abs() / size).min(8) as usize;
        let (n, m) = (left(w[3] as i32, 8), left((w[3] >> 32) as i32, 16));
        let (mut general, mut vector) = ([0; REGISTERS], [0; REGISTERS]);
        for (i, v) in general.iter_mut().enumerate().skip(REGISTERS - n) {
            *v = user::read(w[1].wrapping_sub(8 * (REGISTERS - i) as u64))?;
        }
        for (i, v) in vector.iter_mut().enumerate().skip(REGISTERS - m) {
            *v = user::read(w[2].wrapping_sub(16 * (REGISTERS - i) as u64))?;
        }
        let (next_general, next_vector) = (REGISTERS - n, REGISTERS - m);
        Ok(Areas { general, vector, next_general, next_vector, stack: w[0] })
    }

    fn next(&mut self, float: bool) -> Result<u64, Bad> {
        let (area, at) = if float {
            (&self.vector, &mut self.next_vector)
        } else {
            (&self.general, &mut self.next_general)
        };
        if let Some(v) = area.get(*at) {
            *at += 1;
            return Ok(*v);
        }
        let v = user::read(self.stack).map_err(|_| Bad::Memory(self.stack))?;
        self.stack += 8;
        Ok(v)
    }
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
    let mut areas = match source {
        Source::Values(at) => {
            let bytes = user::read_bytes(at, 8 * shorty.len()).map_err(|_| Bad::Memory(at))?;
            for (letter, b) in shorty.iter().zip(bytes.as_chunks::<8>().0) {
                put(*letter, u64::from_le_bytes(*b), false)?;
            }
            return Ok(());
        }
        Source::Direct(first) => Areas::direct(cpu, first),
        Source::List(at) => Areas::list(at).map_err(|_| Bad::Memory(at))?,
    };
    for letter in shorty {
        let v = areas.next(matches!(letter, b'F' | b'D'))?;
        put(*letter, v, true)?;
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
    fn arguments_go_to_registers_and_then_to_the_stack() {
        let mut stack = vec![0u64; 64];
        let top = stack.as_mut_ptr() as u64 + 512;
        let mut cpu = Cpu { sp: top & !15, ..Cpu::default() };
        let mut w = Writer::new(&mut cpu);
        for i in 0..10 {
            w.integer(100 + i);
            w.float(200 + i);
        }
        w.finish().unwrap();
        assert_eq!((cpu.x[7], cpu.v[7], cpu.sp % 16), (107, 207, 0));
        assert_eq!(user::read::<[u64; 4]>(cpu.sp).unwrap(), [108, 208, 109, 209]);
    }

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
        collect(&Cpu::default(), source, b"IBFSDJ", &mut words, |_| None).unwrap();
        let d = 2.5f64.to_bits();
        assert_eq!(
            words.as_slice(),
            [7, 11, -12i32 as u32, 1.5f32.to_bits(), 13, d as u32, (d >> 32) as u32, 14, 0]
        );
        let bad = collect(&Cpu::default(), Source::Values(16), b"I", &mut words, |_| None);
        assert_eq!(bad, Err(Bad::Memory(16)));
    }
}
