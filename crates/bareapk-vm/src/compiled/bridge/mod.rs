//! Ways between Rust and machine code.
//!
//! Machine code passes arguments as the System V convention does, on each system: the environment and the method, then each
//! number in the next free register of its kind, and the others on the stack, 8 bytes each. Every function keeps a frame
//! pointer, which leads to that of its caller and to the address where it goes on there. Machine code writes nothing down when
//! it calls. A bridge into Rust code leaves a record with its frame pointer, and from there [`walk`](super::walk) finds all
//! activations.

use crate::class::Method;
use crate::object::Ref;
use crate::{Env, Thrown};

#[cfg(target_arch = "aarch64")]
#[path = "arm64.rs"]
mod asm;
#[cfg(target_arch = "riscv64")]
#[path = "riscv64.rs"]
mod asm;
#[cfg(target_arch = "x86_64")]
#[path = "x64.rs"]
mod asm;
#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
#[path = "none.rs"]
mod asm;

pub(crate) use asm::{enter, enter_loop, leave, record};

/// Defines a function that machine code calls, or the type of one. Windows has another convention on x86-64.
macro_rules! machine_fn {
    ($(#[$a:meta])* $v:vis fn $name:ident($($arg:ident: $t:ty),* $(,)?) -> $r:ty $body:block) => {
        #[cfg(target_arch = "x86_64")]
        $(#[$a])*
        $v extern "sysv64" fn $name($($arg: $t),*) -> $r $body
        #[cfg(not(target_arch = "x86_64"))]
        $(#[$a])*
        $v extern "C" fn $name($($arg: $t),*) -> $r $body
    };
}
pub(crate) use machine_fn;

/// Registers for integers, without the two that the environment and the method take.
const INTEGERS: usize = if cfg!(target_arch = "x86_64") { 4 } else { 6 };
const FLOATS: usize = 8;

/// The registers of the arguments. The assembly code knows the layout.
#[repr(C)]
pub(crate) struct Registers {
    integers: [u64; INTEGERS],
    floats: [u64; FLOATS],
}

/// A result in the registers of both kinds.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Raw {
    pub integer: u64,
    pub float: f64,
}

/// Most words that a method can take.
const WORDS: usize = 256;

/// Hands out registers and places on the stack in the order of the arguments.
#[derive(Default)]
struct Places {
    integers: usize,
    floats: usize,
    stack: usize,
}

enum Place {
    Integer(usize),
    Float(usize),
    Stack(usize),
}

impl Places {
    fn next(&mut self, letter: u8) -> Place {
        let is_float = matches!(letter, b'F' | b'D');
        let (used, count) =
            if is_float { (&mut self.floats, FLOATS) } else { (&mut self.integers, INTEGERS) };
        *used += 1;
        if *used <= count {
            return if is_float { Place::Float(*used - 1) } else { Place::Integer(*used - 1) };
        }
        self.stack += 1;
        Place::Stack(self.stack - 1)
    }
}

/// The letters of the arguments, the object included.
fn letters(method: &Method) -> impl Iterator<Item = u8> + '_ {
    (!method.is_static()).then_some(b'L').into_iter().chain(method.shorty()[1..].iter().copied())
}

/// The value of an argument for a register. riscv64 wants integers with their sign.
fn extend(letter: u8, word: u32) -> u64 {
    if letter == b'F' { word.into() } else { word as i32 as i64 as u64 }
}

/// Calls the machine code of a method with the arguments in memory.
///
/// # Safety
/// `code` is the code of the method, and `words` has the words that it takes.
pub(crate) unsafe fn call(env: &Env, method: &Method, words: *const u32, code: *const u8) -> u64 {
    let mut registers = Registers { integers: [0; INTEGERS], floats: [0; FLOATS] };
    let mut stack = [const { std::mem::MaybeUninit::<u64>::uninit() }; WORDS];
    let mut places = Places::default();
    let mut at = words;
    for letter in letters(method) {
        // SAFETY: the caller says that the words are there, and no method has more arguments than `WORDS`.
        unsafe {
            let value = if matches!(letter, b'J' | b'D') {
                at = at.add(2);
                at.sub(2).cast::<u64>().read_unaligned()
            } else {
                at = at.add(1);
                extend(letter, at.sub(1).read())
            };
            match places.next(letter) {
                Place::Integer(n) => registers.integers[n] = value,
                Place::Float(n) => registers.floats[n] = value,
                Place::Stack(n) => _ = stack[n].write(value),
            }
        }
    }
    // SAFETY: the registers and the first `places.stack` entries of the stack have the arguments of the method.
    let raw = unsafe { enter(env, method, &registers, stack.as_ptr().cast(), places.stack, code) };
    match method.shorty()[0] {
        b'F' => u64::from(raw.float.to_bits() as u32),
        b'D' => raw.float.to_bits(),
        b'J' => raw.integer,
        _ => u64::from(raw.integer as u32),
    }
}

machine_fn! {
    /// Runs a method that has no machine code, for [`leave`]. `stack` has the arguments for which no register was left.
    fn run(env: &Env, method: *const Method, registers: &Registers, stack: *const u64) -> u64 {
        // SAFETY: machine code passes methods of the runtime.
        let method = env.keep_method(unsafe { &*method });
        let mut words = [const { std::mem::MaybeUninit::<u32>::uninit() }; WORDS];
        let mut places = Places::default();
        let mut count = 0;
        for letter in letters(method) {
            let value = match places.next(letter) {
                Place::Integer(n) => registers.integers[n],
                Place::Float(n) => registers.floats[n],
                // SAFETY: the caller has put as many arguments there as the method needs.
                Place::Stack(n) => unsafe { stack.add(n).read() },
            };
            words[count].write(value as u32);
            count += 1;
            if matches!(letter, b'J' | b'D') {
                words[count].write((value >> 32) as u32);
                count += 1;
            }
        }
        // The way from machine code to the interpreter is long, so these calls count more than others.
        env.fuel.set(env.fuel.get().saturating_sub(16));
        // SAFETY: the loop has written the first `count` words.
        let words = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u32>(), count) };
        // The exception stays pending, and machine code looks there.
        env.invoke_raw(method, words).unwrap_or_else(|_: Thrown| Ref::NULL.offset().into())
    }
}
